use crate::preview::{Kind, Prepared, Preview};
use anyhow::Result;
use gtk::prelude::*;
use itda::{
    links::FileLink,
    transport::{self, Job, RemoteFile, Session},
};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{Arc, mpsc},
    thread::JoinHandle,
    time::{Duration, Instant},
};

enum Event {
    Selected(u64, RemoteFile, bool),
    Listing(u64, Result<(String, Vec<RemoteFile>), String>),
    Preview(u64, Result<(RemoteFile, Option<Prepared>), String>),
    Progress(u64, u64, u64),
    Downloaded(u64, Result<String, String>),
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
    status: gtk::Label,
    progress: gtk::ProgressBar,
    download: gtk::Button,
    cancel: gtk::Button,
    window: gtk::Window,
    session: Arc<Session>,
    entries: RefCell<Vec<RemoteFile>>,
    selected: RefCell<Option<RemoteFile>>,
    directory: RefCell<String>,
    list_generation: Cell<u64>,
    preview_generation: Cell<u64>,
    download_generation: Cell<u64>,
    list_job: RefCell<Option<Job>>,
    preview_job: RefCell<Option<Job>>,
    download_job: RefCell<Option<Job>>,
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
        let download = gtk::Button::with_label("Download");
        download.set_sensitive(false);
        let cancel = gtk::Button::with_label("Cancel");
        cancel.set_sensitive(false);
        toolbar.pack_start(&up, false, false, 0);
        toolbar.pack_start(&refresh, false, false, 0);
        toolbar.pack_start(&path, true, true, 0);
        toolbar.pack_start(&hidden, false, false, 0);
        toolbar.pack_end(&cancel, false, false, 0);
        toolbar.pack_end(&download, false, false, 0);
        let store = gtk::ListStore::new(&[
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
        for (title, index) in [("Name", 0), ("Size", 1)] {
            let renderer = gtk::CellRendererText::new();
            let column = gtk::TreeViewColumn::new();
            column.set_title(title);
            gtk::prelude::TreeViewColumnExt::pack_start(&column, &renderer, true);
            gtk::prelude::TreeViewColumnExt::add_attribute(&column, &renderer, "text", index);
            column.set_resizable(true);
            column.set_expand(index == 0);
            if index == 0 {
                column.set_min_width(120);
            }
            tree.append_column(&column);
        }
        let scroll = gtk::ScrolledWindow::new(None::<&gtk::Adjustment>, None::<&gtk::Adjustment>);
        scroll.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Automatic);
        scroll.add(&tree);
        scroll.set_size_request(200, -1);
        let preview = Preview::new();
        let preview_panel = gtk::Box::new(gtk::Orientation::Vertical, 0);
        preview_panel.set_size_request(240, -1);
        preview_panel.pack_start(&preview.root, true, true, 0);
        let preview_download =
            gtk::Button::from_icon_name(Some("document-save-symbolic"), gtk::IconSize::Menu);
        preview_download.style_context().add_class("flat");
        preview_download.set_tooltip_text(Some("Download the previewed file"));
        preview_download.set_sensitive(false);
        preview.header.pack_end(&preview_download, false, false, 0);
        let preview_cancel = gtk::Button::with_label("Cancel download");
        preview_cancel.set_no_show_all(true);
        preview.header.pack_end(&preview_cancel, false, false, 0);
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
        let preview_status = gtk::Label::new(None);
        preview_status.set_xalign(0.);
        preview_status.set_ellipsize(pango::EllipsizeMode::Middle);
        preview_status.style_context().add_class("status");
        let preview_progress = gtk::ProgressBar::new();
        preview_progress.set_no_show_all(true);
        preview_panel.pack_end(&preview_status, false, false, 3);
        preview_panel.pack_end(&preview_progress, false, false, 0);
        status
            .bind_property("label", &preview_status, "label")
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
        root.pack_start(&scroll, true, true, 0);
        root.pack_end(&status, false, false, 3);
        root.pack_end(&progress, false, false, 0);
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
            status,
            progress,
            download,
            cancel,
            window: window.clone(),
            session,
            entries: RefCell::new(vec![]),
            selected: RefCell::new(None),
            directory: RefCell::new(".".into()),
            list_generation: Cell::new(0),
            preview_generation: Cell::new(0),
            download_generation: Cell::new(0),
            list_job: RefCell::new(None),
            preview_job: RefCell::new(None),
            download_job: RefCell::new(None),
            send,
            recv,
            workers: RefCell::new(vec![]),
            alive: Cell::new(true),
            ready: Cell::new(false),
            updating: Cell::new(false),
            hidden,
            wanted: RefCell::new(None),
        });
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
                    let index = model.value(&iter, 2).get::<u32>().unwrap_or(u32::MAX) as usize;
                    let file = f.entries.borrow().get(index).cloned();
                    f.download.set_sensitive(
                        file.as_ref().is_some_and(|f| !f.attrs.is_dir())
                            && f.download_job.borrow().is_none(),
                    );
                    f.selected.replace(file);
                }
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
        f.preview_download.connect_clicked(move |_| {
            if let Some(f) = weak.upgrade() {
                // Browsing another row must not change what the preview's Save button downloads.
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
            if let Some(f) = weak.upgrade()
                && let Some(job) = f.download_job.borrow().as_ref()
            {
                job.cancel();
                f.status.set_text("Cancelling download…");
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
        f
    }
    fn file_at(&self, path: &gtk::TreePath) -> Option<RemoteFile> {
        let iter = self.store.iter(path)?;
        self.entries
            .borrow()
            .get(self.store.value(&iter, 2).get::<u32>().unwrap_or(u32::MAX) as usize)
            .cloned()
    }
    pub fn set_ready(self: &Rc<Self>, ready: bool) {
        if self.ready.replace(ready) != ready {
            if ready {
                self.list(".".into());
            } else {
                self.status
                    .set_text("SSH disconnected. Reconnect to browse files.");
            }
        }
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
        self.preview_download.set_sensitive(false);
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
        self.selected.borrow_mut().take();
        self.download.set_sensitive(false);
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
    fn download_selected(self: &Rc<Self>) {
        let Some(file) = self.selected.borrow().clone() else {
            return;
        };
        self.download_file(file);
    }
    fn download_file(self: &Rc<Self>, file: RemoteFile) {
        if self.download_job.borrow().is_some() {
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
        let generation = self.download_generation.get() + 1;
        self.download_generation.set(generation);
        let job = self.session.job();
        self.download_job.replace(Some(job.clone()));
        self.cancel.set_sensitive(true);
        self.download.set_sensitive(false);
        self.preview_download.set_sensitive(false);
        self.progress.set_fraction(0.);
        self.progress.show();
        self.status.set_text("Downloading…");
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
                    self.selected.replace(Some(file.clone()));
                    self.preview_file.replace(Some(file.clone()));
                    self.preview_download
                        .set_sensitive(self.download_job.borrow().is_none());
                    self.download
                        .set_sensitive(self.download_job.borrow().is_none());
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
                            self.status.set_text(&format!("{} items", files.len()));
                            self.entries.replace(files);
                            self.render_list();
                        }
                        Err(e) => self.status.set_text(&e),
                    }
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
                            self.selected.replace(Some(file.clone()));
                            self.download
                                .set_sensitive(self.download_job.borrow().is_none());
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
                    self.status.set_text(&format!(
                        "Downloading {} / {}",
                        transport::display_size(Some(done)),
                        transport::display_size(Some(total))
                    ));
                }
                Event::Downloaded(generation, result)
                    if generation == self.download_generation.get() =>
                {
                    self.download_job.borrow_mut().take();
                    self.cancel.set_sensitive(false);
                    self.preview_download
                        .set_sensitive(self.preview_file.borrow().is_some());
                    self.download
                        .set_sensitive(self.selected.borrow().is_some());
                    self.progress.hide();
                    self.status.set_text(&match result {
                        Ok(path) => format!("Saved to {path}"),
                        Err(e) => e,
                    });
                }
                _ => (),
            }
        }
        self.preview.tick();
        self.workers.borrow_mut().retain_mut(|w| !w.is_finished());
    }
    pub fn shutdown(&self) {
        if !self.alive.replace(false) {
            return;
        }
        for job in [&self.list_job, &self.preview_job, &self.download_job] {
            if let Some(j) = job.borrow_mut().take() {
                j.cancel();
            }
        }
        self.preview.clear();
        self.preview_file.borrow_mut().take();
        self.preview_download.set_sensitive(false);
        self.preview_panel.hide();
    }
    pub fn refresh(self: &Rc<Self>) {
        let path = self.directory.borrow().clone();
        self.list(path);
    }
    pub fn idle(&self) -> bool {
        self.workers.borrow().iter().all(|w| w.is_finished())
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
        for (i, file) in self.entries.borrow().iter().enumerate() {
            if file.name.starts_with('.') && !self.hidden.is_active() {
                continue;
            }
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
                    (
                        1,
                        &if file.attrs.is_dir() {
                            "—".into()
                        } else {
                            transport::display_size(file.attrs.size)
                        },
                    ),
                    (2, &(i as u32)),
                ],
            );
            if wanted.as_deref() == Some(&file.path) {
                self.tree.selection().select_iter(&iter);
                self.selected.replace(Some(file.clone()));
            }
        }
        self.download.set_sensitive(
            self.selected
                .borrow()
                .as_ref()
                .is_some_and(|f| !f.attrs.is_dir())
                && self.download_job.borrow().is_none(),
        );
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
