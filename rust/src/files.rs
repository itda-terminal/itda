use crate::preview::{Kind, Prepared, Preview};
use anyhow::{Context, Result, ensure};
use gtk::prelude::*;
use itda::{
    links::FileLink,
    transport::{self, Job, RemoteFile, Session, UploadPlan},
};
use std::{
    cell::{Cell, RefCell},
    cmp::Reverse,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, mpsc},
    thread::JoinHandle,
    time::{Duration, Instant},
};

const FILE_INDEX: u32 = 4;

#[derive(Clone, Copy, PartialEq, Eq)]
enum FileOrder {
    Name,
    Type,
    Modified,
}

fn file_type(file: &RemoteFile) -> String {
    match file.attrs.permissions.map(|mode| mode & 0o170000) {
        Some(0o040000) => "Folder".into(),
        Some(0o120000) => "Symbolic link".into(),
        Some(0o010000) => "FIFO".into(),
        Some(0o140000) => "Socket".into(),
        Some(0o020000) => "Character device".into(),
        Some(0o060000) => "Block device".into(),
        _ => Path::new(&file.name)
            .extension()
            .and_then(|ext| ext.to_str())
            .filter(|ext| !ext.is_empty())
            .map_or_else(|| "File".into(), str::to_uppercase),
    }
}

fn modified_text(mtime: Option<u32>) -> glib::GString {
    mtime
        .and_then(|t| glib::DateTime::from_unix_local(i64::from(t)).ok())
        .and_then(|date| date.format("%Y-%m-%d %H:%M").ok())
        .unwrap_or_else(|| "Unknown".into())
}

fn sort_rows_by<K: Ord>(rows: &mut [(u32, &RemoteFile)], key: impl Fn(&RemoteFile) -> Option<K>) {
    rows.sort_by_cached_key(|&(_, file)| {
        let value = key(file);
        (
            !file.attrs.is_dir(),
            value.is_none(),
            value,
            file.name.to_lowercase(),
            file.name.as_str(),
        )
    });
}

impl FileOrder {
    fn sort(self, rows: &mut [(u32, &RemoteFile)], descending: bool) {
        match (self, descending) {
            (Self::Name, false) => sort_rows_by(rows, |_| Some(())),
            (Self::Name, true) => sort_rows_by(rows, |f| Some(Reverse(f.name.to_lowercase()))),
            (Self::Type, false) => sort_rows_by(rows, |f| Some(file_type(f).to_lowercase())),
            (Self::Type, true) => {
                sort_rows_by(rows, |f| Some(Reverse(file_type(f).to_lowercase())))
            }
            (Self::Modified, false) => sort_rows_by(rows, |f| f.attrs.mtime),
            (Self::Modified, true) => sort_rows_by(rows, |f| f.attrs.mtime.map(Reverse)),
        }
    }
}

enum Event {
    Selected(u64, RemoteFile, bool),
    Listing(u64, Result<(String, Vec<RemoteFile>), String>),
    Preview(u64, Result<(RemoteFile, Option<Prepared>), String>),
    Progress(u64, u64, u64),
    Downloaded(u64, Result<String, String>),
    UploadPrepared(u64, Result<UploadPlan, String>),
    UploadProgress(u64, usize, usize, String, u64, u64),
    Uploaded(u64, String, usize, usize, Result<(), String>),
}
pub struct Files {
    pub root: gtk::Box,
    pub navigation: gtk::Box,
    pub preview: Rc<Preview>,
    pub preview_panel: gtk::Box,
    preview_download: gtk::Button,
    preview_file: RefCell<Option<RemoteFile>>,
    path: gtk::Entry,
    tree: gtk::TreeView,
    store: gtk::ListStore,
    order: Cell<(FileOrder, bool)>,
    status: gtk::Label,
    download_status: gtk::Label,
    download_name: RefCell<String>,
    progress: gtk::ProgressBar,
    download: gtk::Button,
    upload: gtk::Button,
    upload_hint: gtk::Label,
    cancel: gtk::Button,
    window: gtk::Window,
    session: Arc<Session>,
    entries: RefCell<Vec<RemoteFile>>,
    selected: RefCell<Option<RemoteFile>>,
    directory: RefCell<String>,
    list_generation: Cell<u64>,
    preview_generation: Cell<u64>,
    download_generation: Cell<u64>,
    upload_generation: Cell<u64>,
    list_job: RefCell<Option<Job>>,
    preview_job: RefCell<Option<Job>>,
    download_job: RefCell<Option<Job>>,
    upload_job: RefCell<Option<Job>>,
    directory_ready: Cell<bool>,
    drop_directory: RefCell<Option<String>>,
    send: mpsc::Sender<Event>,
    recv: mpsc::Receiver<Event>,
    workers: RefCell<Vec<JoinHandle<()>>>,
    alive: Cell<bool>,
    ready: Cell<bool>,
    updating: Cell<bool>,
    hidden: gtk::CheckButton,
    wanted: RefCell<Option<String>>,
}
impl Files {
    pub fn new(window: &gtk::Window, session: Arc<Session>) -> Rc<Self> {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.style_context().add_class("files");
        let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        toolbar.style_context().add_class("toolbar");
        let up = gtk::Button::with_label("Up");
        let refresh = gtk::Button::with_label("Refresh");
        let hidden = gtk::CheckButton::with_label("Hidden");
        let path = gtk::Entry::new();
        path.set_text("~");
        path.set_hexpand(true);
        path.set_tooltip_text(Some("Remote path · Enter to open"));
        let download = download_button();
        let upload = gtk::Button::with_label("Upload…");
        upload.set_image(Some(&gtk::Image::from_icon_name(
            Some("go-up-symbolic"),
            gtk::IconSize::Menu,
        )));
        upload.set_always_show_image(true);
        let cancel = gtk::Button::with_label("Cancel");
        cancel.set_tooltip_text(Some("Cancel the current transfer"));
        cancel.set_no_show_all(true);
        cancel.set_sensitive(false);
        toolbar.pack_start(&up, false, false, 0);
        toolbar.pack_start(&refresh, false, false, 0);
        toolbar.pack_start(&path, true, true, 0);
        toolbar.pack_start(&hidden, false, false, 0);
        let upload_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        upload_row.style_context().add_class("toolbar");
        upload_row.pack_start(&upload, false, false, 0);
        let upload_hint = gtk::Label::new(Some("Connect to upload files"));
        upload_hint.set_xalign(0.);
        upload_hint.set_hexpand(true);
        upload_hint.set_ellipsize(pango::EllipsizeMode::Middle);
        upload_hint.style_context().add_class("status");
        upload_row.pack_start(&upload_hint, true, true, 0);
        upload_row.pack_end(&cancel, false, false, 0);
        upload_row.pack_end(&download, false, false, 0);
        let store = gtk::ListStore::new(&[
            String::static_type(),
            String::static_type(),
            String::static_type(),
            String::static_type(),
            u32::static_type(),
        ]);
        let tree = gtk::TreeView::with_model(&store);
        tree.style_context().add_class("file-list");
        tree.set_headers_visible(true);
        tree.set_enable_search(true);
        tree.set_search_column(0);
        tree.set_activate_on_single_click(false);
        let mut sort_headers = Vec::new();
        for (index, (title, order)) in [
            ("Name", Some(FileOrder::Name)),
            ("Type", Some(FileOrder::Type)),
            ("Size", None),
            ("Modified", Some(FileOrder::Modified)),
        ]
        .into_iter()
        .enumerate()
        {
            let renderer = gtk::CellRendererText::new();
            let column = gtk::TreeViewColumn::new();
            column.set_title(title);
            gtk::prelude::TreeViewColumnExt::pack_start(&column, &renderer, true);
            gtk::prelude::TreeViewColumnExt::add_attribute(
                &column,
                &renderer,
                "text",
                index as i32,
            );
            column.set_resizable(true);
            column.set_expand(index == 0);
            if index == 0 {
                renderer.set_ellipsize(pango::EllipsizeMode::Middle);
                column.set_min_width(120);
            } else if order == Some(FileOrder::Type) {
                renderer.set_ellipsize(pango::EllipsizeMode::End);
                renderer.set_width_chars(8);
                renderer.set_max_width_chars(16);
            }
            tree.append_column(&column);
            if let Some(order) = order {
                column.set_clickable(true);
                column.set_sort_indicator(order == FileOrder::Name);
                if let Some(button) = column.button() {
                    button.set_tooltip_text(Some(match order {
                        FileOrder::Name => "Sort by name",
                        FileOrder::Type => "Sort by file type",
                        FileOrder::Modified => "Sort by modification time (local time)",
                    }));
                }
                sort_headers.push((column, order));
            }
        }
        let scroll = gtk::ScrolledWindow::new(None::<&gtk::Adjustment>, None::<&gtk::Adjustment>);
        scroll.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Automatic);
        scroll.add(&tree);
        scroll.set_size_request(200, -1);
        let preview = Preview::new();
        let preview_panel = gtk::Box::new(gtk::Orientation::Vertical, 0);
        preview_panel.set_size_request(240, -1);
        preview_panel.pack_start(&preview.root, true, true, 0);
        // Keep the file action below its title, outside the compact zoom/close header.
        let actions = gtk::Box::new(gtk::Orientation::Vertical, 4);
        actions.style_context().add_class("download-actions");
        let action_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let preview_download = download_button();
        preview_download
            .style_context()
            .add_class("suggested-action");
        action_row.pack_start(&preview_download, true, true, 0);
        let preview_cancel = gtk::Button::with_label("Cancel");
        preview_cancel.set_tooltip_text(Some("Cancel the current transfer"));
        preview_cancel.set_no_show_all(true);
        action_row.pack_end(&preview_cancel, false, false, 0);
        actions.pack_start(&action_row, false, false, 0);
        let download_hint = gtk::Label::new(Some("Save to this computer"));
        download_hint.style_context().add_class("status");
        download_hint.set_xalign(0.);
        actions.pack_start(&download_hint, false, false, 0);
        preview.root.pack_start(&actions, false, false, 0);
        preview.root.reorder_child(&actions, 1);
        let group = gtk::SizeGroup::new(gtk::SizeGroupMode::Vertical);
        group.add_widget(&preview.header);
        for column in tree.columns() {
            if let Some(button) = column.button() {
                group.add_widget(&button);
            }
        }
        let status = gtk::Label::new(Some("Authenticate in the terminal to browse files."));
        status.set_xalign(0.);
        status.set_ellipsize(pango::EllipsizeMode::End);
        status.style_context().add_class("status");
        let progress = gtk::ProgressBar::new();
        progress.set_no_show_all(true);
        progress.hide();
        let download_status = gtk::Label::new(None);
        download_status.set_xalign(0.);
        download_status.set_ellipsize(pango::EllipsizeMode::Middle);
        download_status.style_context().add_class("status");
        download_status.set_no_show_all(true);
        let preview_status = gtk::Label::new(None);
        preview_status.set_no_show_all(true);
        preview_status.set_xalign(0.);
        preview_status.set_ellipsize(pango::EllipsizeMode::Middle);
        preview_status.style_context().add_class("status");
        let preview_progress = gtk::ProgressBar::new();
        preview_progress.set_no_show_all(true);
        preview_panel.pack_end(&preview_status, false, false, 3);
        preview_panel.pack_end(&preview_progress, false, false, 0);
        download_status
            .bind_property("label", &preview_status, "label")
            .sync_create()
            .build();
        download_status
            .bind_property("tooltip-text", &preview_status, "tooltip-text")
            .sync_create()
            .build();
        download_status
            .bind_property("visible", &preview_status, "visible")
            .sync_create()
            .build();
        progress
            .bind_property("fraction", &preview_progress, "fraction")
            .sync_create()
            .build();
        progress
            .bind_property("visible", &preview_progress, "visible")
            .sync_create()
            .build();
        cancel
            .bind_property("sensitive", &preview_cancel, "sensitive")
            .sync_create()
            .build();
        cancel
            .bind_property("sensitive", &preview_cancel, "visible")
            .sync_create()
            .build();
        preview_panel.show_all();
        preview_panel.set_no_show_all(true);
        preview_panel.hide();
        toolbar.show_all();
        toolbar.set_no_show_all(true);
        toolbar.hide();
        root.pack_start(&upload_row, false, false, 0);
        root.pack_start(&scroll, true, true, 0);
        root.pack_end(&status, false, false, 3);
        root.pack_end(&progress, false, false, 0);
        root.pack_end(&download_status, false, false, 3);
        let (send, recv) = mpsc::channel();
        let f = Rc::new(Self {
            root,
            navigation: toolbar,
            preview,
            preview_panel,
            preview_download,
            preview_file: RefCell::new(None),
            path,
            tree,
            store,
            order: Cell::new((FileOrder::Name, false)),
            status,
            download_status,
            download_name: RefCell::new(String::new()),
            progress,
            download,
            upload,
            upload_hint,
            cancel,
            window: window.clone(),
            session,
            entries: RefCell::new(vec![]),
            selected: RefCell::new(None),
            directory: RefCell::new(".".into()),
            list_generation: Cell::new(0),
            preview_generation: Cell::new(0),
            download_generation: Cell::new(0),
            upload_generation: Cell::new(0),
            list_job: RefCell::new(None),
            preview_job: RefCell::new(None),
            download_job: RefCell::new(None),
            upload_job: RefCell::new(None),
            directory_ready: Cell::new(false),
            drop_directory: RefCell::new(None),
            send,
            recv,
            workers: RefCell::new(vec![]),
            alive: Cell::new(true),
            ready: Cell::new(false),
            updating: Cell::new(false),
            hidden,
            wanted: RefCell::new(None),
        });
        for (header, order) in sort_headers {
            let weak = Rc::downgrade(&f);
            header.connect_clicked(move |header| {
                if let Some(f) = weak.upgrade() {
                    let (current, descending) = f.order.get();
                    let descending = if current == order {
                        !descending
                    } else {
                        order == FileOrder::Modified
                    };
                    f.order.set((order, descending));
                    for column in f.tree.columns() {
                        column.set_sort_indicator(column == *header);
                    }
                    header.set_sort_order(if descending {
                        gtk::SortType::Descending
                    } else {
                        gtk::SortType::Ascending
                    });
                    f.sort_list();
                }
            });
        }
        let weak = Rc::downgrade(&f);
        f.hidden.connect_toggled(move |_| {
            if let Some(f) = weak.upgrade() {
                f.render_list();
            }
        });
        let weak = Rc::downgrade(&f);
        up.connect_clicked(move |_| {
            if let Some(f) = weak.upgrade() {
                let p = transport::parent(&f.directory.borrow());
                f.list(p);
            }
        });
        let weak = Rc::downgrade(&f);
        refresh.connect_clicked(move |_| {
            if let Some(f) = weak.upgrade() {
                let p = f.directory.borrow().clone();
                f.list(p);
            }
        });
        let weak = Rc::downgrade(&f);
        f.path.connect_activate(move |entry| {
            if let Some(f) = weak.upgrade() {
                let p = entry.text().to_string();
                let p = if p == "~" {
                    ".".into()
                } else {
                    p.strip_prefix("~/").unwrap_or(&p).into()
                };
                f.list(p);
            }
        });
        let weak = Rc::downgrade(&f);
        f.tree.connect_row_activated(move |_, path, _| {
            if let Some(f) = weak.upgrade()
                && let Some(file) = f.file_at(path)
            {
                if file.attrs.is_dir() {
                    f.list(file.path);
                } else {
                    f.open(file.path, None, None, false);
                }
            }
        });
        let weak = Rc::downgrade(&f);
        f.tree.selection().connect_changed(move |selection| {
            if let Some(f) = weak.upgrade() {
                if f.updating.get() {
                    return;
                }
                if let Some((model, iter)) = selection.selected() {
                    let index = file_index(&model, &iter);
                    let file = f.entries.borrow().get(index).cloned();
                    f.selected.replace(file);
                } else {
                    f.selected.borrow_mut().take();
                }
                f.update_download_actions();
            }
        });
        let weak = Rc::downgrade(&f);
        f.preview.close.connect_clicked(move |_| {
            if let Some(f) = weak.upgrade() {
                f.close_preview();
            }
        });
        let weak = Rc::downgrade(&f);
        f.download.connect_clicked(move |_| {
            if let Some(f) = weak.upgrade() {
                f.download_selected();
            }
        });
        let weak = Rc::downgrade(&f);
        f.upload.connect_clicked(move |_| {
            if let Some(f) = weak.upgrade() {
                f.choose_upload();
            }
        });
        f.install_upload_drop(&f.root.clone().upcast());
        f.install_upload_drop(&f.tree.clone().upcast());
        let weak = Rc::downgrade(&f);
        f.preview_download.connect_clicked(move |_| {
            if let Some(f) = weak.upgrade() {
                // Browsing another row must not change the preview's download target.
                let file = f.preview_file.borrow().clone();
                if let Some(file) = file {
                    f.download_file(file);
                }
            }
        });
        let weak = Rc::downgrade(&f);
        preview_cancel.connect_clicked(move |_| {
            if let Some(f) = weak.upgrade() {
                f.cancel.emit_clicked();
            }
        });
        let weak = Rc::downgrade(&f);
        f.cancel.connect_clicked(move |_| {
            if let Some(f) = weak.upgrade() {
                for active in [&f.download_job, &f.upload_job] {
                    if let Some(job) = active.borrow().as_ref() {
                        job.cancel();
                    }
                }
                f.set_download_status("Cancelling transfer…");
            }
        });
        let weak = Rc::downgrade(&f);
        glib::timeout_add_local(Duration::from_millis(60), move || {
            let Some(f) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if !f.alive.get() {
                return glib::ControlFlow::Break;
            }
            f.poll();
            glib::ControlFlow::Continue
        });
        f.update_download_actions();
        f
    }
    fn file_at(&self, path: &gtk::TreePath) -> Option<RemoteFile> {
        let iter = self.store.iter(path)?;
        self.entries
            .borrow()
            .get(file_index(&self.store, &iter))
            .cloned()
    }
    pub fn set_ready(self: &Rc<Self>, ready: bool) {
        if self.ready.replace(ready) != ready {
            if ready {
                self.list(".".into());
            } else {
                self.directory_ready.set(false);
                if let Some(job) = self.upload_job.borrow().as_ref() {
                    job.cancel();
                }
                self.status
                    .set_text("SSH disconnected. Reconnect to browse files.");
            }
        }
        self.update_download_actions();
    }
    pub fn list(self: &Rc<Self>, path: String) {
        if !self.ready.get() {
            self.status.set_text("Authenticate in the terminal first.");
            return;
        }
        if let Some(job) = self.list_job.borrow_mut().take() {
            job.cancel();
        }
        let generation = self.list_generation.get() + 1;
        self.list_generation.set(generation);
        let job = self.session.job();
        self.list_job.replace(Some(job.clone()));
        self.directory_ready.set(false);
        self.update_download_actions();
        self.status.set_text("Loading remote folder…");
        let session = self.session.clone();
        let send = self.send.clone();
        self.workers.borrow_mut().push(std::thread::spawn(move || {
            let result = (|| session.sftp(job)?.list(&path))().map_err(|e| format!("{e:#}"));
            let _ = send.send(Event::Listing(generation, result));
        }));
    }
    pub fn close_preview(&self) {
        self.preview_generation
            .set(self.preview_generation.get() + 1);
        if let Some(job) = self.preview_job.borrow_mut().take() {
            job.cancel();
        }
        self.preview.clear();
        self.preview_file.borrow_mut().take();
        self.update_download_actions();
        self.preview_panel.hide();
        self.status.set_text("Preview closed.");
    }
    pub fn open_link(self: &Rc<Self>, link: FileLink, directory: Option<String>) {
        let path = match link.remote_path(directory.as_deref()) {
            Ok(p) => p,
            Err(_) => {
                let dialog = gtk::Dialog::with_buttons(
                    Some("Remote working directory"),
                    Some(&self.window),
                    gtk::DialogFlags::MODAL,
                    &[
                        ("Cancel", gtk::ResponseType::Cancel),
                        ("Open", gtk::ResponseType::Accept),
                    ],
                );
                let label = gtk::Label::new(Some(
                    "The shell did not report its working directory.\nEnter the remote folder for this relative file link.",
                ));
                let entry = gtk::Entry::new();
                entry.set_placeholder_text(Some("/home/user/project or ~/project"));
                entry.set_text(&self.directory.borrow());
                entry.set_activates_default(true);
                dialog.set_default_response(gtk::ResponseType::Accept);
                dialog.content_area().pack_start(&label, false, false, 8);
                dialog.content_area().pack_start(&entry, false, false, 8);
                dialog.show_all();
                let answer = dialog.run();
                let folder = entry.text().to_string();
                dialog.close();
                if answer != gtk::ResponseType::Accept {
                    return;
                }
                match link.remote_path(Some(&folder)) {
                    Ok(p) => p,
                    Err(e) => {
                        self.close_preview();
                        self.preview.loading(&link.path);
                        self.preview.error(&e.to_string());
                        self.preview_panel.show();
                        self.status.set_text(&e.to_string());
                        return;
                    }
                }
            }
        };
        self.open(path, link.line, link.column, true);
    }
    fn open(self: &Rc<Self>, path: String, line: Option<u32>, column: Option<u32>, navigate: bool) {
        if !self.ready.get() {
            self.status.set_text("Authenticate in the terminal first.");
            return;
        }
        self.close_preview();
        let generation = self.preview_generation.get();
        self.preview.loading(&path);
        self.preview_panel.show();
        self.status.set_text(&format!("Loading {path}…"));
        // The list action continues to follow the highlighted row while the preview loads.
        let job = self.session.job();
        self.preview_job.replace(Some(job.clone()));
        let session = self.session.clone();
        let send = self.send.clone();
        self.workers.borrow_mut().push(std::thread::spawn(move || {
            let result = (|| -> Result<_> {
                let mut sftp = session.sftp(job)?;
                let file = sftp.inspect(&path)?;
                if file.attrs.is_dir() {
                    return Ok((file, None));
                }
                let _ = send.send(Event::Selected(generation, file.clone(), navigate));
                let Some(kind) = Kind::for_name(&file.name) else {
                    return Ok((file, None));
                };
                let cache = tempfile::Builder::new().prefix("itda-preview-").tempdir()?;
                sftp.download(
                    &file.path,
                    &cache.path().join("preview"),
                    Some(kind.limit()),
                    |_, _| {},
                )?;
                let prepared = Prepared {
                    cache,
                    name: file.name.clone(),
                    kind,
                    line,
                    column,
                };
                Ok((file, Some(prepared)))
            })()
            .map_err(|e| format!("{e:#}"));
            let _ = send.send(Event::Preview(generation, result));
        }));
    }
    fn transfer_busy(&self) -> bool {
        self.download_job.borrow().is_some() || self.upload_job.borrow().is_some()
    }
    fn can_upload(&self) -> bool {
        self.alive.get() && self.ready.get() && self.directory_ready.get() && !self.transfer_busy()
    }
    fn choose_upload(self: &Rc<Self>) {
        if !self.can_upload() {
            return;
        }
        let directory = self.directory.borrow().clone();
        let dialog = gtk::FileChooserDialog::new(
            Some("Upload files to the server"),
            Some(&self.window),
            gtk::FileChooserAction::Open,
        );
        dialog.set_select_multiple(true);
        dialog.set_local_only(true);
        dialog.add_buttons(&[
            ("Cancel", gtk::ResponseType::Cancel),
            ("Upload", gtk::ResponseType::Accept),
        ]);
        let target = gtk::Label::new(Some(&format!(
            "Destination: {}:{directory}",
            self.session.host.name
        )));
        target.set_xalign(0.);
        target.set_line_wrap(true);
        target.set_line_wrap_mode(pango::WrapMode::WordChar);
        target.show();
        dialog.set_extra_widget(&target);
        let response = dialog.run();
        let sources = dialog.filenames();
        dialog.close();
        if response == gtk::ResponseType::Accept {
            self.queue_upload(sources, directory);
        }
    }
    fn install_upload_drop(self: &Rc<Self>, widget: &gtk::Widget) {
        widget.drag_dest_set(
            gtk::DestDefaults::empty(),
            &[gtk::TargetEntry::new(
                "text/uri-list",
                gtk::TargetFlags::empty(),
                0,
            )],
            gdk::DragAction::COPY,
        );
        let weak = Rc::downgrade(self);
        widget.connect_drag_motion(move |widget, context, _, _, time| {
            let allowed = weak.upgrade().is_some_and(|f| f.can_upload())
                && widget.drag_dest_find_target(context, None).is_some()
                && context.actions().contains(gdk::DragAction::COPY);
            if allowed {
                widget.drag_highlight();
            } else {
                widget.drag_unhighlight();
            }
            context.drag_status(
                if allowed {
                    gdk::DragAction::COPY
                } else {
                    gdk::DragAction::empty()
                },
                time,
            );
            true
        });
        widget.connect_drag_leave(|widget, _, _| widget.drag_unhighlight());
        let weak = Rc::downgrade(self);
        widget.connect_drag_drop(move |widget, context, _, _, time| {
            widget.drag_unhighlight();
            if let Some(f) = weak.upgrade()
                && f.can_upload()
                && let Some(target) = widget.drag_dest_find_target(context, None)
                && context.actions().contains(gdk::DragAction::COPY)
            {
                f.drop_directory.replace(Some(f.directory.borrow().clone()));
                widget.drag_get_data(context, &target, time);
                return true;
            }
            context.drag_finish(false, false, time);
            true
        });
        let weak = Rc::downgrade(self);
        widget.connect_drag_data_received(move |widget, context, _, _, data, _, time| {
            widget.stop_signal_emission_by_name("drag-data-received");
            let accepted = weak.upgrade().is_some_and(|f| {
                let directory = f.drop_directory.borrow_mut().take();
                match (directory, local_drop_paths(&data.uris())) {
                    (Some(directory), Ok(paths)) => f.queue_upload(paths, directory),
                    (_, Err(error)) => {
                        if !f.transfer_busy() {
                            f.set_download_status(&format!("Cannot upload: {error:#}"));
                        }
                        false
                    }
                    _ => false,
                }
            });
            context.drag_finish(accepted, false, time);
        });
    }
    fn queue_upload(self: &Rc<Self>, sources: Vec<PathBuf>, directory: String) -> bool {
        if !self.can_upload() || sources.is_empty() {
            return false;
        }
        let generation = self.upload_generation.get() + 1;
        self.upload_generation.set(generation);
        let job = self.session.job();
        self.upload_job.replace(Some(job.clone()));
        self.update_download_actions();
        self.progress.set_fraction(0.);
        self.progress.show();
        self.set_download_status(&format!(
            "Checking {} files for upload to {}:{directory}…",
            sources.len(),
            self.session.host.name
        ));
        let session = self.session.clone();
        let send = self.send.clone();
        self.workers.borrow_mut().push(std::thread::spawn(move || {
            let result = (|| session.sftp(job)?.plan_upload(&sources, &directory))()
                .map_err(|e| format!("{e:#}"));
            let _ = send.send(Event::UploadPrepared(generation, result));
        }));
        true
    }
    fn confirm_upload(&self, plan: &UploadPlan) -> bool {
        let conflicts: Vec<_> = plan.files.iter().filter(|file| file.replace).collect();
        if conflicts.is_empty() {
            return true;
        }
        let dialog = gtk::MessageDialog::new(
            Some(&self.window),
            gtk::DialogFlags::MODAL,
            gtk::MessageType::Question,
            gtk::ButtonsType::None,
            "Replace existing files?",
        );
        let names = conflicts
            .iter()
            .take(6)
            .map(|file| file.name.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let extra = if conflicts.len() > 6 {
            format!("\n… and {} more", conflicts.len() - 6)
        } else {
            String::new()
        };
        dialog.format_secondary_text(Some(&format!(
            "{} existing files in {}:{} will be replaced:\n\n{names}{extra}\n\nOther selected files will be uploaded as new files.",
            conflicts.len(), self.session.host.name, plan.directory,
        )));
        dialog.add_buttons(&[
            ("Cancel", gtk::ResponseType::Cancel),
            ("Replace", gtk::ResponseType::Accept),
        ]);
        dialog.set_default_response(gtk::ResponseType::Cancel);
        let response = dialog.run();
        dialog.close();
        response == gtk::ResponseType::Accept
    }
    fn start_upload(self: &Rc<Self>, generation: u64, plan: UploadPlan) {
        let Some(job) = self.upload_job.borrow().clone() else {
            return;
        };
        if !self.alive.get()
            || !self.ready.get()
            || job.check().is_err()
            || !self.confirm_upload(&plan)
            || !self.alive.get()
            || !self.ready.get()
            || job.check().is_err()
        {
            job.cancel();
            self.upload_job.borrow_mut().take();
            self.progress.hide();
            self.set_download_status("Upload cancelled.");
            self.update_download_actions();
            return;
        }
        let session = self.session.clone();
        let send = self.send.clone();
        self.workers.borrow_mut().push(std::thread::spawn(move || {
            let mut completed = 0;
            let total_files = plan.files.len();
            let result = (|| -> Result<()> {
                let mut sftp = session.sftp(job.clone())?;
                for (index, file) in plan.files.iter().enumerate() {
                    job.check()?;
                    let mut last = Instant::now() - Duration::from_secs(1);
                    sftp.upload(&file.local, &file.remote, file.replace, |done, total| {
                        if last.elapsed() >= Duration::from_millis(100) || done == total {
                            let _ = send.send(Event::UploadProgress(
                                generation,
                                index,
                                total_files,
                                file.name.clone(),
                                done,
                                total,
                            ));
                            last = Instant::now();
                        }
                    })
                    .with_context(|| format!("Could not upload {}", file.name))?;
                    completed += 1;
                }
                Ok(())
            })()
            .map_err(|e| format!("{e:#}"));
            let _ = send.send(Event::Uploaded(
                generation,
                plan.directory,
                completed,
                total_files,
                result,
            ));
        }));
    }
    fn download_selected(self: &Rc<Self>) {
        let Some(file) = self.selected.borrow().clone() else {
            return;
        };
        self.download_file(file);
    }
    fn download_file(self: &Rc<Self>, file: RemoteFile) {
        if self.transfer_busy() || !self.alive.get() || !self.ready.get() || !file.attrs.is_file() {
            return;
        }
        let dialog = gtk::FileChooserDialog::new(
            Some("Download remote file"),
            Some(&self.window),
            gtk::FileChooserAction::Save,
        );
        dialog.add_buttons(&[
            ("Cancel", gtk::ResponseType::Cancel),
            ("Download", gtk::ResponseType::Accept),
        ]);
        dialog.set_current_name(&file.name);
        dialog.set_do_overwrite_confirmation(true);
        let answer = dialog.run();
        let destination = dialog.filename();
        dialog.close();
        if answer != gtk::ResponseType::Accept {
            return;
        }
        let Some(destination) = destination else {
            return;
        };
        if self.transfer_busy() || !self.alive.get() || !self.ready.get() {
            return;
        }
        let generation = self.download_generation.get() + 1;
        self.download_generation.set(generation);
        let job = self.session.job();
        self.download_job.replace(Some(job.clone()));
        self.download_name.replace(file.name.clone());
        self.update_download_actions();
        self.progress.set_fraction(0.);
        self.progress.show();
        self.set_download_status(&format!("Downloading {}…", file.name));
        let session = self.session.clone();
        let send = self.send.clone();
        self.workers.borrow_mut().push(std::thread::spawn(move || {
            let mut last = Instant::now() - Duration::from_secs(1);
            let result = (|| -> Result<String> {
                session
                    .sftp(job)?
                    .download(&file.path, &destination, None, |done, total| {
                        if last.elapsed() >= Duration::from_millis(100) || done == total {
                            let _ = send.send(Event::Progress(generation, done, total));
                            last = Instant::now();
                        }
                    })?;
                Ok(destination.display().to_string())
            })()
            .map_err(|e| format!("{e:#}"));
            let _ = send.send(Event::Downloaded(generation, result));
        }));
    }
    fn poll(self: &Rc<Self>) {
        for event in self.recv.try_iter() {
            match event {
                Event::Selected(generation, file, navigate)
                    if generation == self.preview_generation.get() =>
                {
                    self.preview_file.replace(Some(file.clone()));
                    self.update_download_actions();
                    if navigate {
                        self.wanted.replace(Some(file.path.clone()));
                        if file.name.starts_with('.') {
                            self.hidden.set_active(true);
                        }
                        let parent = transport::parent(&file.path);
                        if *self.directory.borrow() == parent {
                            self.render_list();
                        } else {
                            self.list(parent);
                        }
                    }
                }
                Event::Listing(generation, result) if generation == self.list_generation.get() => {
                    self.list_job.borrow_mut().take();
                    match result {
                        Ok((path, files)) => {
                            self.directory.replace(path.clone());
                            self.path.set_text(&path);
                            self.directory_ready.set(true);
                            self.status.set_text(&format!("{} items", files.len()));
                            self.entries.replace(files);
                            self.render_list();
                        }
                        Err(e) => self.status.set_text(&e),
                    }
                    self.update_download_actions();
                }
                Event::Preview(generation, result)
                    if generation == self.preview_generation.get() =>
                {
                    self.preview_job.borrow_mut().take();
                    match result {
                        Ok((file, prepared)) => {
                            if file.attrs.is_dir() {
                                self.preview.error("This is a folder. Select Files & Preview to browse its contents.");
                                self.list(file.path);
                                continue;
                            }
                            // A late preview result must not replace the user's list selection.
                            self.status.set_text(&file.path);
                            if let Some(prepared) = prepared {
                                if let Err(e) = self.preview.show(prepared) {
                                    self.status.set_text(&e.to_string());
                                }
                            } else {
                                self.preview.error("No inline preview for this file type.\nUse Download to save a local copy.");
                            }
                        }
                        Err(e) => {
                            self.preview.error(&e);
                            self.status.set_text(&e);
                        }
                    }
                }
                Event::Progress(generation, done, total)
                    if generation == self.download_generation.get() =>
                {
                    self.progress.set_fraction(if total == 0 {
                        0.
                    } else {
                        done as f64 / total as f64
                    });
                    self.set_download_status(&format!(
                        "Downloading {} · {} / {}",
                        self.download_name.borrow(),
                        transport::display_size(Some(done)),
                        transport::display_size(Some(total))
                    ));
                }
                Event::Downloaded(generation, result)
                    if generation == self.download_generation.get() =>
                {
                    self.download_job.borrow_mut().take();
                    self.update_download_actions();
                    self.progress.hide();
                    self.set_download_status(&match result {
                        Ok(path) => format!("Saved to {path}"),
                        Err(e) => format!("{}: {e}", self.download_name.borrow()),
                    });
                }
                Event::UploadPrepared(generation, result)
                    if generation == self.upload_generation.get()
                        && self.upload_job.borrow().is_some() =>
                {
                    match result {
                        Ok(plan) => self.start_upload(generation, plan),
                        Err(error) => {
                            self.upload_job.borrow_mut().take();
                            self.progress.hide();
                            self.set_download_status(&format!("Cannot upload: {error}"));
                            self.update_download_actions();
                        }
                    }
                }
                Event::UploadProgress(generation, index, count, name, done, total)
                    if generation == self.upload_generation.get()
                        && self.upload_job.borrow().is_some() =>
                {
                    let fraction = if total == 0 {
                        0.
                    } else {
                        done as f64 / total as f64
                    };
                    self.progress
                        .set_fraction((index as f64 + fraction) / count.max(1) as f64);
                    let cancelling = self
                        .upload_job
                        .borrow()
                        .as_ref()
                        .is_some_and(|job| job.check().is_err());
                    self.set_download_status(&if cancelling {
                        "Cancelling transfer…".into()
                    } else {
                        format!(
                            "Uploading {name} ({} / {count}) · {} / {}",
                            index + 1,
                            transport::display_size(Some(done)),
                            transport::display_size(Some(total))
                        )
                    });
                }
                Event::Uploaded(generation, directory, completed, count, result)
                    if generation == self.upload_generation.get()
                        && self.upload_job.borrow().is_some() =>
                {
                    self.upload_job.borrow_mut().take();
                    self.progress.hide();
                    self.set_download_status(&match result {
                        Ok(()) => format!(
                            "Uploaded {completed} files to {}:{directory}",
                            self.session.host.name
                        ),
                        Err(error) => format!(
                            "Uploaded {completed} of {count} files to {}:{directory}. {error}",
                            self.session.host.name
                        ),
                    });
                    if self.ready.get() && *self.directory.borrow() == directory {
                        self.refresh();
                    }
                    self.update_download_actions();
                }
                _ => (),
            }
        }
        self.preview.tick();
        self.workers.borrow_mut().retain_mut(|w| !w.is_finished());
    }
    fn set_download_status(&self, message: &str) {
        self.download_status.set_text(message);
        self.download_status.set_tooltip_text(Some(message));
        self.download_status.show();
    }
    fn update_download_actions(&self) {
        let busy = self.transfer_busy();
        self.cancel.set_sensitive(busy);
        self.cancel.set_visible(busy);
        self.upload.set_sensitive(self.can_upload());
        let hint = if !self.alive.get() || !self.ready.get() {
            "Connect to upload files".into()
        } else if busy {
            "Wait for the current transfer, or cancel it".into()
        } else if !self.directory_ready.get() {
            "Open a remote folder to upload files".into()
        } else {
            format!(
                "Drop files here to upload to {}:{}",
                self.session.host.name,
                self.directory.borrow()
            )
        };
        self.upload_hint.set_text(&hint);
        self.upload_hint.set_tooltip_text(Some(&hint));
        self.upload.set_tooltip_text(Some(&hint));
        for (button, file, empty_hint) in [
            (&self.download, &self.selected, "Select a file to download"),
            (
                &self.preview_download,
                &self.preview_file,
                "Open a file to download",
            ),
        ] {
            let file = file.borrow();
            let available = self.alive.get() && self.ready.get();
            button.set_sensitive(
                available && !busy && file.as_ref().is_some_and(|f| f.attrs.is_file()),
            );
            let hint = if !available {
                "Connect to the host to download files".into()
            } else if busy {
                "Wait for the current transfer, or cancel it".into()
            } else if let Some(file) = file.as_ref() {
                if file.attrs.is_file() {
                    format!("Download {} to this computer", file.name)
                } else {
                    "Select a regular file; folders cannot be downloaded".into()
                }
            } else {
                empty_hint.into()
            };
            button.set_tooltip_text(Some(&hint));
        }
    }
    pub fn shutdown(&self) {
        if !self.alive.replace(false) {
            return;
        }
        for job in [
            &self.list_job,
            &self.preview_job,
            &self.download_job,
            &self.upload_job,
        ] {
            if let Some(j) = job.borrow_mut().take() {
                j.cancel();
            }
        }
        self.preview.clear();
        self.drop_directory.borrow_mut().take();
        self.preview_file.borrow_mut().take();
        self.update_download_actions();
        self.preview_panel.hide();
    }
    pub fn refresh(self: &Rc<Self>) {
        let path = self.directory.borrow().clone();
        self.list(path);
    }
    pub fn idle(&self) -> bool {
        self.workers.borrow().iter().all(|w| w.is_finished())
    }
    fn sort_list(&self) {
        let entries = self.entries.borrow();
        let mut rows = Vec::new();
        self.store.foreach(|model, _, iter| {
            rows.push((rows.len() as u32, &entries[file_index(model, iter)]));
            false
        });
        if rows.len() > 1 {
            let (order, descending) = self.order.get();
            order.sort(&mut rows, descending);
            let positions: Vec<_> = rows.into_iter().map(|(position, _)| position).collect();
            self.store.reorder(&positions);
        }
    }
    fn render_list(&self) {
        self.updating.set(true);
        let wanted = self
            .wanted
            .borrow_mut()
            .take()
            .or_else(|| self.selected.borrow().as_ref().map(|f| f.path.clone()));
        self.store.clear();
        self.selected.borrow_mut().take();
        let entries = self.entries.borrow();
        let show_hidden = self.hidden.is_active();
        let mut rows: Vec<_> = entries
            .iter()
            .enumerate()
            .filter(|(_, file)| show_hidden || !file.name.starts_with('.'))
            .map(|(i, file)| (i as u32, file))
            .collect();
        let (order, descending) = self.order.get();
        order.sort(&mut rows, descending);
        for (index, file) in rows {
            let iter = self.store.insert_with_values(
                None,
                &[
                    (
                        0,
                        &format!(
                            "{}{}",
                            if file.attrs.is_dir() { "▸ " } else { "" },
                            file.name
                        ),
                    ),
                    (1, &file_type(file)),
                    (
                        2,
                        &if file.attrs.is_dir() {
                            "—".into()
                        } else {
                            transport::display_size(file.attrs.size)
                        },
                    ),
                    (3, &modified_text(file.attrs.mtime)),
                    (FILE_INDEX, &index),
                ],
            );
            if wanted.as_deref() == Some(&file.path) {
                self.tree.selection().select_iter(&iter);
                self.selected.replace(Some(file.clone()));
            }
        }
        self.update_download_actions();
        self.updating.set(false);
    }
    pub fn join(&self) {
        for worker in self.workers.borrow_mut().drain(..) {
            let _ = worker.join();
        }
    }
}
impl Drop for Files {
    fn drop(&mut self) {
        self.shutdown();
        self.join();
    }
}

fn file_index(model: &impl IsA<gtk::TreeModel>, iter: &gtk::TreeIter) -> usize {
    model
        .value(iter, FILE_INDEX as i32)
        .get::<u32>()
        .expect("file list index") as usize
}

fn local_drop_paths(uris: &[glib::GString]) -> Result<Vec<PathBuf>> {
    ensure!(!uris.is_empty(), "Drop files from your local file manager");
    uris.iter()
        .map(|uri| {
            let (path, host) =
                glib::filename_from_uri(uri).context("Only local files can be uploaded")?;
            ensure!(
                host.is_none_or(|host| host.is_empty() || host.eq_ignore_ascii_case("localhost")),
                "Only files on this computer can be uploaded"
            );
            ensure!(path.is_absolute(), "A local file needs an absolute path");
            Ok(path)
        })
        .collect()
}

fn download_button() -> gtk::Button {
    let button = gtk::Button::with_label("Download");
    button.set_image(Some(&gtk::Image::from_icon_name(
        Some("folder-download-symbolic"),
        gtk::IconSize::Menu,
    )));
    button.set_always_show_image(true);
    button.set_sensitive(false);
    button
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use itda::{hosts::Host, transport::Attrs};

    fn file(name: &str, mode: u32, mtime: Option<u32>) -> RemoteFile {
        RemoteFile {
            name: name.into(),
            path: format!("/remote/{name}"),
            attrs: Attrs {
                size: Some(4096),
                permissions: Some(mode),
                mtime,
            },
        }
    }

    #[test]
    fn file_list_metadata_uses_extensions_and_local_modification_time() {
        assert_eq!(file_type(&file("plot.PnG", 0o100644, None)), "PNG");
        assert_eq!(file_type(&file("plots.v2", 0o040755, None)), "Folder");
        assert_eq!(
            file_type(&file("link.png", 0o120777, None)),
            "Symbolic link"
        );
        for name in ["README", ".env", "report."] {
            assert_eq!(file_type(&file(name, 0o100644, None)), "File");
        }
        let local = glib::DateTime::from_local(2026, 9, 15, 14, 30, 59.).unwrap();
        assert_eq!(
            modified_text(Some(local.to_unix() as u32)),
            "2026-09-15 14:30"
        );
        assert_eq!(modified_text(None), "Unknown");
    }

    #[test]
    fn dropped_uris_preserve_names_and_reject_nonlocal_sources() {
        let name = PathBuf::from("/tmp/영상 with spaces;$.MOV");
        let uri = glib::filename_to_uri(&name, None).unwrap();
        assert_eq!(local_drop_paths(&[uri]).unwrap(), vec![name]);
        assert_eq!(
            local_drop_paths(&["file://localhost/tmp/a%20b".into()]).unwrap(),
            vec![PathBuf::from("/tmp/a b")]
        );
        for uri in [
            "https://example.com/a",
            "sftp://server/a",
            "file://other-server/tmp/a",
            "not-a-uri",
        ] {
            assert!(local_drop_paths(&[uri.into()]).is_err());
        }
        assert!(local_drop_paths(&[]).is_err());
    }

    fn settle() {
        let until = Instant::now() + Duration::from_millis(100);
        while Instant::now() < until {
            while glib::MainContext::default().pending() {
                glib::MainContext::default().iteration(false);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn save_snapshot(name: &str, capture: impl FnOnce() -> gdk_pixbuf::Pixbuf) {
        if let Some(directory) = std::env::var_os("ITDA_UI_SCREENSHOTS") {
            let directory = std::path::PathBuf::from(directory);
            std::fs::create_dir_all(&directory).unwrap();
            capture().savev(directory.join(name), "png", &[]).unwrap();
        }
    }

    fn snapshot(window: &gtk::Window, name: &str) {
        save_snapshot(name, || {
            // Render GTK's current widget tree; an Xvfb window buffer can lag after dialogs.
            let width = window.allocated_width();
            let height = window.allocated_height();
            let surface =
                gtk::cairo::ImageSurface::create(gtk::cairo::Format::ARgb32, width, height)
                    .unwrap();
            window.draw(&gtk::cairo::Context::new(&surface).unwrap());
            gdk::pixbuf_get_from_surface(&surface, 0, 0, width, height).unwrap()
        });
    }

    fn assert_download_target(button: &gtk::Button, expected: &str) {
        let observed = Rc::new(RefCell::new(None));
        let result = observed.clone();
        glib::idle_add_local_once(move || {
            for window in gtk::Window::list_toplevels() {
                if let Ok(dialog) = window.downcast::<gtk::FileChooserDialog>()
                    && dialog.get_visible()
                    && dialog.action() == gtk::FileChooserAction::Save
                {
                    result.replace(dialog.current_name().map(|name| name.to_string()));
                    dialog.response(gtk::ResponseType::Cancel);
                }
            }
        });
        button.emit_clicked();
        assert_eq!(observed.borrow().as_deref(), Some(expected));
    }

    pub(crate) fn file_list_headers_sort_and_preserve_selection() {
        let window = gtk::OffscreenWindow::new();
        window.set_default_size(420, 320);
        let files = Files::new(
            window.upcast_ref(),
            Session::new(Host::new("Files", "itda-ui-test.invalid")).unwrap(),
        );
        window.add(&files.root);
        window.show_all();
        files.ready.set(true);
        let listing = vec![
            file("run.csv", 0o100644, Some(1_750_000_001)),
            file("notes.TXT", 0o100644, Some(1_750_000_002)),
            file("A.CSV", 0o100644, Some(1_750_000_001)),
            file("README", 0o100644, None),
            file("plots.v2", 0o040755, None),
            file(".env", 0o100644, Some(0)),
        ];
        let refresh = || {
            files
                .send
                .send(Event::Listing(0, Ok(("/remote".into(), listing.clone()))))
                .unwrap();
            files.poll();
        };
        let names = || {
            let mut names = Vec::new();
            files.store.foreach(|_, path, _| {
                names.push(files.file_at(path).unwrap().name);
                false
            });
            names
        };
        refresh();
        assert_eq!(
            names(),
            ["plots.v2", "A.CSV", "notes.TXT", "README", "run.csv"]
        );
        files
            .tree
            .selection()
            .select_path(&gtk::TreePath::from_indicesv(&[2]));
        let name = files.tree.column(0).unwrap();
        let kind = files.tree.column(1).unwrap();
        let modified = files.tree.column(3).unwrap();
        let click = |column: &gtk::TreeViewColumn| {
            let button = column.button().unwrap().downcast::<gtk::Button>().unwrap();
            assert!(button.is_mapped() && button.is_sensitive());
            button.emit_clicked();
        };
        settle();
        click(&kind);
        assert!(kind.is_sort_indicator() && !name.is_sort_indicator());
        assert_eq!(
            names(),
            ["plots.v2", "A.CSV", "run.csv", "README", "notes.TXT"]
        );
        assert_download_target(&files.download, "notes.TXT");
        click(&kind);
        assert_eq!(
            names(),
            ["plots.v2", "notes.TXT", "README", "A.CSV", "run.csv"]
        );
        click(&modified);
        assert_eq!(modified.sort_order(), gtk::SortType::Descending);
        assert_eq!(
            names(),
            ["plots.v2", "notes.TXT", "A.CSV", "run.csv", "README"]
        );
        click(&modified);
        assert_eq!(
            names(),
            ["plots.v2", "A.CSV", "run.csv", "notes.TXT", "README"]
        );
        files.hidden.set_active(true);
        refresh();
        assert_eq!(
            names(),
            [
                "plots.v2",
                ".env",
                "A.CSV",
                "run.csv",
                "notes.TXT",
                "README"
            ]
        );
        let (model, selected) = files.tree.selection().selected().unwrap();
        assert_eq!(
            model.value(&selected, 0).get::<String>().unwrap(),
            "notes.TXT"
        );
        assert_eq!(model.value(&selected, 1).get::<String>().unwrap(), "TXT");
        assert_eq!(
            model.value(&selected, 3).get::<String>().unwrap(),
            modified_text(listing[1].attrs.mtime).as_str()
        );
        assert_eq!(
            files.selected.borrow().as_ref().unwrap().path,
            "/remote/notes.TXT"
        );
        settle();
        save_snapshot("file-list-modified-420px.png", || window.pixbuf().unwrap());
        click(&name);
        assert_eq!(
            names(),
            [
                "plots.v2",
                ".env",
                "A.CSV",
                "notes.TXT",
                "README",
                "run.csv"
            ]
        );
        files.shutdown();
        window.close();
    }

    // Called by the single ignored GTK test, after GTK is initialized on its thread.
    pub(crate) fn download_actions_follow_their_file_and_fit_a_narrow_preview() {
        let css = gtk::CssProvider::new();
        css.load_from_data(include_bytes!("../assets/style.css"))
            .unwrap();
        gtk::StyleContext::add_provider_for_screen(
            &gdk::Screen::default().unwrap(),
            &css,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        let window = gtk::Window::new(gtk::WindowType::Toplevel);
        window.set_default_size(240, 460);
        let session = Session::new(Host::new("UI fixture", "itda-ui-test.invalid")).unwrap();
        let files = Files::new(&window, session);
        let preview_cancel = files
            .preview_download
            .parent()
            .unwrap()
            .downcast::<gtk::Box>()
            .unwrap()
            .children()
            .into_iter()
            .filter_map(|widget| widget.downcast::<gtk::Button>().ok())
            .find(|button| button.label().as_deref() == Some("Cancel"))
            .unwrap();
        window.add(&files.preview_panel);
        window.show_all();
        files.preview_panel.show();
        files.ready.set(true); // Fixture events below never start an SSH connection.
        let previewed = file(
            "experiment-results-with-a-long-filename.txt",
            0o100644,
            None,
        );
        let selected = file("another-file.txt", 0o100644, None);
        let folder = file("results", 0o040755, None);
        files
            .entries
            .replace(vec![previewed.clone(), selected.clone(), folder]);
        files.render_list();
        files
            .tree
            .selection()
            .select_path(&gtk::TreePath::from_indicesv(&[1]));
        files.preview.loading(&previewed.name);
        let cache = tempfile::tempdir().unwrap();
        std::fs::write(
            cache.path().join("preview"),
            "Experiment results\n\nRun 01: complete\nRun 02: complete\n",
        )
        .unwrap();
        files
            .send
            .send(Event::Selected(0, previewed.clone(), false))
            .unwrap();
        files
            .send
            .send(Event::Preview(
                0,
                Ok((
                    previewed.clone(),
                    Some(Prepared {
                        cache,
                        name: previewed.name.clone(),
                        kind: Kind::Text,
                        line: None,
                        column: None,
                    }),
                )),
            ))
            .unwrap();
        files.poll();
        settle();
        assert!(files.preview_download.is_mapped() && files.preview_download.is_sensitive());
        assert!(!files.cancel.get_visible() && !preview_cancel.is_mapped());
        assert!(
            window.allocated_width() <= 242,
            "Actions must fit the 240px panel"
        );
        assert!(files.preview_download.allocated_height() >= 32);
        snapshot(&window, "download-240px.png");
        // A late preview result must not redirect the selected-file action.
        assert_download_target(&files.download, &selected.name);
        assert_download_target(&files.preview_download, &previewed.name);
        assert!(files.download_job.borrow().is_none());

        let job = files.session.job();
        files.download_job.replace(Some(job.clone()));
        files.download_name.replace(previewed.name.clone());
        files.cancel.set_sensitive(true);
        files.progress.show();
        files.update_download_actions();
        files.send.send(Event::Progress(0, 2048, 4096)).unwrap();
        files.poll();
        files.status.set_text("Loading another folder…");
        assert!(files.download_status.text().contains(&previewed.name));
        assert_eq!(files.progress.fraction(), 0.5);
        assert!(!files.download.is_sensitive() && !files.preview_download.is_sensitive());
        // The list toolbar is not mounted in this preview-only fixture.
        assert!(files.cancel.get_visible());
        settle();
        assert!(preview_cancel.is_mapped());
        assert!(
            window.allocated_width() <= 242,
            "Cancel must fit beside Download"
        );
        snapshot(&window, "download-active-240px.png");
        files
            .tree
            .selection()
            .select_path(&gtk::TreePath::from_indicesv(&[0]));
        preview_cancel.emit_clicked();
        assert!(job.check().is_err());
        files
            .send
            .send(Event::Downloaded(0, Err("Cancelled".into())))
            .unwrap();
        files.poll();
        assert!(
            !files.download.is_sensitive(),
            "Folders must stay disabled after a transfer"
        );
        assert!(files.preview_download.is_sensitive());
        assert!(!files.cancel.get_visible() && !files.progress.get_visible());
        assert!(!preview_cancel.is_mapped());
        files
            .tree
            .selection()
            .select_path(&gtk::TreePath::from_indicesv(&[1]));
        assert!(files.download.is_sensitive());
        files.tree.selection().unselect_all();
        assert!(!files.download.is_sensitive());
        files.set_ready(false);
        assert!(!files.preview_download.is_sensitive());
        files.ready.set(true);
        files.update_download_actions();
        files
            .send
            .send(Event::Downloaded(0, Ok("/local/experiment.txt".into())))
            .unwrap();
        files.poll();
        window.resize(420, 460);
        settle();
        snapshot(&window, "download-complete-420px.png");
        files.close_preview();
        assert!(!files.preview_download.is_sensitive());
        files
            .send
            .send(Event::Selected(0, previewed, false))
            .unwrap();
        files.poll();
        assert!(
            !files.preview_download.is_sensitive(),
            "A stale event cannot reopen a closed file"
        );
        files.shutdown();
        window.close();
    }

    pub(crate) fn upload_actions_choose_confirm_cancel_and_ignore_stale_events() {
        let window = gtk::Window::new(gtk::WindowType::Toplevel);
        window.set_default_size(700, 420);
        let files = Files::new(
            &window,
            Session::new(Host::new("UI fixture", "itda-ui-test.invalid")).unwrap(),
        );
        let layout = gtk::Box::new(gtk::Orientation::Vertical, 0);
        layout.pack_start(&files.navigation, false, false, 0);
        layout.pack_start(&files.root, true, true, 0);
        window.add(&layout);
        window.show_all();
        files.navigation.show();
        assert!(!files.upload.is_sensitive());
        assert!(!files.queue_upload(vec!["/tmp/file".into()], "/remote".into()));
        files.ready.set(true);
        files.directory_ready.set(true);
        files.directory.replace("/remote/outputs".into());
        files.path.set_text("/remote/outputs");
        files.status.set_text("0 items");
        files.update_download_actions();
        assert!(
            gtk::IconTheme::default()
                .unwrap()
                .has_icon("go-up-symbolic")
        );
        assert!(files.upload.is_sensitive());
        assert!(!files.download.is_sensitive());
        assert!(
            files
                .upload_hint
                .text()
                .contains("UI fixture:/remote/outputs")
        );
        for widget in [
            files.root.clone().upcast::<gtk::Widget>(),
            files.tree.clone().upcast(),
        ] {
            assert!(
                widget
                    .drag_dest_get_target_list()
                    .unwrap()
                    .find(&gdk::Atom::intern("text/uri-list"))
                    .is_some()
            );
        }
        let observed = Rc::new(Cell::new(false));
        let result = observed.clone();
        glib::idle_add_local_once(move || {
            for window in gtk::Window::list_toplevels() {
                if let Ok(dialog) = window.downcast::<gtk::FileChooserDialog>()
                    && dialog.title().as_deref() == Some("Upload files to the server")
                {
                    result.set(
                        dialog.action() == gtk::FileChooserAction::Open
                            && dialog.selects_multiple()
                            && dialog.is_local_only()
                            && dialog
                                .extra_widget()
                                .and_then(|w| w.downcast::<gtk::Label>().ok())
                                .is_some_and(|label| label.text().contains("/remote/outputs")),
                    );
                    dialog.response(gtk::ResponseType::Cancel);
                }
            }
        });
        files.upload.emit_clicked();
        assert!(observed.get());
        assert!(files.upload_job.borrow().is_none());

        let plan = UploadPlan {
            directory: "/remote/outputs".into(),
            files: vec![itda::transport::UploadFile {
                local: "/tmp/sim2real_fail.MOV".into(),
                remote: "/remote/outputs/sim2real_fail.MOV".into(),
                name: "sim2real_fail.MOV".into(),
                replace: true,
            }],
        };
        for accept in [false, true] {
            glib::idle_add_local_once(move || {
                for window in gtk::Window::list_toplevels() {
                    if let Ok(dialog) = window.downcast::<gtk::MessageDialog>()
                        && dialog.get_visible()
                        && dialog
                            .secondary_text()
                            .is_some_and(|text| text.contains("sim2real_fail.MOV"))
                    {
                        dialog.response(if accept {
                            gtk::ResponseType::Accept
                        } else {
                            gtk::ResponseType::Cancel
                        });
                    }
                }
            });
            assert_eq!(files.confirm_upload(&plan), accept);
        }
        let job = files.session.job();
        files.upload_job.replace(Some(job.clone()));
        files.upload_generation.set(7);
        files.progress.show();
        files.update_download_actions();
        files
            .send
            .send(Event::UploadProgress(
                7,
                0,
                2,
                "sim2real_fail.MOV".into(),
                50,
                100,
            ))
            .unwrap();
        files.poll();
        assert_eq!(files.progress.fraction(), 0.25);
        assert!(!files.upload.is_sensitive() && !files.download.is_sensitive());
        assert!(files.cancel.is_sensitive());
        assert!(!files.queue_upload(vec!["/tmp/another".into()], "/remote".into()));
        settle();
        snapshot(&window, "upload-active-700px.png");
        files.cancel.emit_clicked();
        assert!(job.check().is_err());
        files.directory.replace("/remote/another-folder".into());
        files.path.set_text("/remote/another-folder");
        files
            .send
            .send(Event::Uploaded(
                7,
                "/remote/outputs".into(),
                1,
                2,
                Err("Cancelled".into()),
            ))
            .unwrap();
        files.poll();
        assert!(files.upload.is_sensitive());
        assert!(!files.progress.get_visible() && !files.cancel.get_visible());
        assert!(files.download_status.text().contains("Uploaded 1 of 2"));
        assert!(files.download_status.text().contains("/remote/outputs"));
        assert_eq!(*files.directory.borrow(), "/remote/another-folder");
        assert!(files.list_job.borrow().is_none());
        let status = files.download_status.text();
        files
            .send
            .send(Event::UploadProgress(7, 1, 2, "stale".into(), 100, 100))
            .unwrap();
        files.poll();
        assert_eq!(files.download_status.text(), status);
        files.directory_ready.set(false);
        files.update_download_actions();
        assert!(!files.upload.is_sensitive());
        files.directory_ready.set(true);
        files.update_download_actions();
        window.resize(420, 420);
        settle();
        assert!(
            window.allocated_width() <= 422,
            "Transfer actions must fit at 420px"
        );
        snapshot(&window, "upload-complete-420px.png");
        let job = files.session.job();
        files.upload_job.replace(Some(job.clone()));
        files.set_ready(false);
        assert!(job.check().is_err());
        assert!(!files.upload.is_sensitive());
        files.shutdown();
        window.close();
    }
}
