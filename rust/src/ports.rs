use gtk::prelude::*;
use itda::{
    forward::{Forward, Target},
    links::WebLink,
    transport::{Job, Session},
};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::Rc,
    sync::{Arc, mpsc},
    thread::JoinHandle,
    time::Duration,
};

enum Action {
    Open(WebLink),
    Stop(Target),
}
struct Update {
    result: Result<Option<(Forward, WebLink)>, String>,
    entries: Vec<Forward>,
}
pub struct Ports {
    pub button: gtk::Button,
    popover: gtk::Popover,
    input: gtk::Entry,
    add: gtk::Button,
    list: gtk::Box,
    status: gtk::Label,
    workspace_status: gtk::Label,
    session: Arc<Session>,
    alive: Cell<bool>,
    ready: Cell<bool>,
    busy: Cell<bool>,
    entries: RefCell<Vec<Forward>>,
    urls: RefCell<BTreeMap<Target, WebLink>>,
    job: RefCell<Option<Job>>,
    send: mpsc::Sender<Update>,
    recv: mpsc::Receiver<Update>,
    workers: RefCell<Vec<JoinHandle<()>>>,
}
impl Ports {
    pub fn new(session: Arc<Session>, workspace_status: &gtk::Label) -> Rc<Self> {
        let button = gtk::Button::with_label("Ports");
        button.set_tooltip_text(Some(
            "Open remote web apps through SSH · Viser, Jupyter, TensorBoard",
        ));
        let popover = gtk::Popover::new(Some(&button));
        let content = gtk::Box::new(gtk::Orientation::Vertical, 8);
        content.set_border_width(12);
        let title = gtk::Label::new(Some(&format!("Web ports · {}", session.host.name)));
        title.set_xalign(0.);
        title.set_max_width_chars(55);
        title.set_ellipsize(pango::EllipsizeMode::End);
        content.pack_start(&title, false, false, 0);
        let note = gtk::Label::new(Some(
            "Click a localhost URL in the terminal, or enter a remote port / URL.",
        ));
        note.set_line_wrap(true);
        note.set_max_width_chars(55);
        note.set_xalign(0.);
        content.pack_start(&note, false, false, 0);
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let input = gtk::Entry::new();
        input.set_placeholder_text(Some("8080 or http://localhost:8080"));
        input.set_width_chars(34);
        input.set_max_length(8192);
        let add = gtk::Button::with_label("Open");
        row.pack_start(&input, true, true, 0);
        row.pack_end(&add, false, false, 0);
        content.pack_start(&row, false, false, 0);
        let list = gtk::Box::new(gtk::Orientation::Vertical, 6);
        let scroll = gtk::ScrolledWindow::new(None::<&gtk::Adjustment>, None::<&gtk::Adjustment>);
        scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scroll.set_propagate_natural_height(true);
        scroll.set_max_content_height(260);
        scroll.add(&list);
        content.pack_start(&scroll, true, true, 0);
        let status = gtk::Label::new(Some("Authenticate in the terminal first."));
        status.set_line_wrap(true);
        status.set_max_width_chars(60);
        status.set_xalign(0.);
        status.set_selectable(true);
        content.pack_start(&status, false, false, 0);
        let hint = gtk::Label::new(Some(
            "Local access only · Closing the workspace stops its forwards.\nStop prevents new connections; open browser sessions may stay connected.",
        ));
        hint.set_line_wrap(true);
        hint.set_max_width_chars(60);
        hint.set_xalign(0.);
        hint.style_context().add_class("muted");
        content.pack_start(&hint, false, false, 0);
        popover.add(&content);
        let (send, recv) = mpsc::channel();
        let ports = Rc::new(Self {
            button,
            popover,
            input,
            add,
            list,
            status,
            workspace_status: workspace_status.clone(),
            session,
            alive: Cell::new(true),
            ready: Cell::new(false),
            busy: Cell::new(false),
            entries: RefCell::new(vec![]),
            urls: RefCell::new(BTreeMap::new()),
            job: RefCell::new(None),
            send,
            recv,
            workers: RefCell::new(vec![]),
        });
        let weak = Rc::downgrade(&ports);
        ports.button.connect_clicked(move |_| {
            if let Some(p) = weak.upgrade() {
                p.show();
            }
        });
        let weak = Rc::downgrade(&ports);
        ports.add.connect_clicked(move |_| {
            if let Some(p) = weak.upgrade() {
                p.enter();
            }
        });
        let weak = Rc::downgrade(&ports);
        ports.input.connect_activate(move |_| {
            if let Some(p) = weak.upgrade() {
                p.enter();
            }
        });
        let weak = Rc::downgrade(&ports);
        glib::timeout_add_local(Duration::from_millis(100), move || {
            let Some(p) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if !p.alive.get() {
                return glib::ControlFlow::Break;
            }
            p.poll();
            glib::ControlFlow::Continue
        });
        ports.render();
        ports
    }
    fn show(&self) {
        self.popover.show_all();
        self.popover.popup();
    }
    fn message(&self, message: &str) {
        self.status.set_text(message);
        self.workspace_status.set_text(message);
    }
    fn enter(self: &Rc<Self>) {
        let input = self.input.text();
        let input = input.trim();
        let link = input
            .parse::<u16>()
            .ok()
            .and_then(|port| Target::new("localhost", port))
            .map(WebLink::for_target)
            .or_else(|| WebLink::parse(input, true));
        match link {
            Some(link) => self.open(link),
            None => self.message("Enter a port from 1 to 65535, or an HTTP(S) URL on localhost, 127.0.0.1, 0.0.0.0, [::1] or [::]."),
        }
    }
    pub fn set_ready(self: &Rc<Self>, ready: bool) {
        if self.ready.replace(ready) != ready {
            self.status.set_text(if ready {
                "Ready to forward a web port."
            } else {
                "SSH disconnected. Reconnect to open web apps."
            });
            self.render();
        }
    }
    pub fn open(self: &Rc<Self>, link: WebLink) {
        self.start(Action::Open(link));
    }
    fn start(self: &Rc<Self>, action: Action) {
        if !self.alive.get() {
            return;
        }
        if !self.ready.get() {
            self.message("Authenticate or reconnect before opening a web port.");
            self.show();
            return;
        }
        if self.busy.get() {
            self.message("A port operation is in progress. Try again when it finishes.");
            return;
        }
        self.busy.set(true);
        self.message(match action {
            Action::Open(_) => "Opening SSH web port…",
            Action::Stop(_) => "Stopping SSH web port…",
        });
        self.render();
        let session = self.session.clone();
        let job = session.job();
        self.job.replace(Some(job.clone()));
        let send = self.send.clone();
        self.workers.borrow_mut().push(std::thread::spawn(move || {
            let result = match action {
                Action::Open(link) => session
                    .open_forward(link.target, &job)
                    .map(|entry| Some((entry, link))),
                Action::Stop(target) => session.stop_forward(target, &job).map(|_| None),
            }
            .map_err(|e| format!("{e:#}"));
            let _ = send.send(Update {
                result,
                entries: session.forwards(),
            });
        }));
    }
    fn poll(self: &Rc<Self>) {
        if !self.alive.get() {
            return;
        }
        for update in self.recv.try_iter() {
            self.busy.set(false);
            self.job.borrow_mut().take();
            self.urls
                .borrow_mut()
                .retain(|target, _| update.entries.iter().any(|e| e.target == *target));
            self.entries.replace(update.entries);
            match update.result {
                Ok(Some((entry, link))) => {
                    let url = link.local_url(entry.local_port);
                    self.urls.borrow_mut().insert(entry.target, link);
                    if self.ready.get() {
                        match gio::AppInfo::launch_default_for_uri(
                            &url,
                            None::<&gio::AppLaunchContext>,
                        ) {
                            Ok(()) => self.message(&format!(
                                "Web port {} → localhost:{} · Opened in browser",
                                entry.target.label(),
                                entry.local_port
                            )),
                            Err(e) => {
                                self.message(&format!("Port is forwarded, but the browser could not open: {e}. Use Copy URL."));
                                self.show();
                            }
                        }
                    } else {
                        self.message("SSH disconnected before the browser could open. Reconnect and try again.");
                    }
                }
                Ok(None) => self.message(
                    "Forward stopped. Existing browser connections may remain until closed.",
                ),
                Err(e) => {
                    self.message(&format!("Web port: {e}"));
                    self.show();
                }
            }
            self.render();
        }
        self.workers.borrow_mut().retain(|w| !w.is_finished());
    }
    fn render(self: &Rc<Self>) {
        let enabled = self.ready.get() && !self.busy.get();
        self.input.set_sensitive(enabled);
        self.add.set_sensitive(enabled);
        for child in self.list.children() {
            self.list.remove(&child);
        }
        let entries = self.entries.borrow();
        self.button.set_label(&if entries.is_empty() {
            "Ports".into()
        } else {
            format!("Ports · {}", entries.len())
        });
        if entries.is_empty() {
            let label = gtk::Label::new(Some("No forwarded ports"));
            label.set_xalign(0.);
            self.list.pack_start(&label, false, false, 4);
        }
        for entry in entries.iter() {
            let row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            let label = gtk::Label::new(Some(&format!(
                "{} → localhost:{}{}",
                entry.target.label(),
                entry.local_port,
                if !self.ready.get() {
                    " · Disconnected"
                } else if !entry.active {
                    " · Cleanup pending"
                } else {
                    ""
                }
            )));
            label.set_xalign(0.);
            row.pack_start(&label, true, true, 0);
            let link = self
                .urls
                .borrow()
                .get(&entry.target)
                .cloned()
                .unwrap_or_else(|| WebLink::for_target(entry.target));
            let open = gtk::Button::with_label("Open");
            open.set_sensitive(enabled && entry.active);
            let weak = Rc::downgrade(self);
            let open_link = link.clone();
            open.connect_clicked(move |_| {
                if let Some(p) = weak.upgrade() {
                    p.open(open_link.clone());
                }
            });
            row.pack_start(&open, false, false, 0);
            let copy = gtk::Button::with_label("Copy URL");
            copy.set_sensitive(enabled && entry.active);
            let url = link.local_url(entry.local_port);
            copy.connect_clicked(move |_| {
                gtk::Clipboard::get(&gdk::SELECTION_CLIPBOARD).set_text(&url);
            });
            row.pack_start(&copy, false, false, 0);
            let stop = gtk::Button::with_label("Stop");
            stop.set_sensitive(enabled);
            let weak = Rc::downgrade(self);
            let target = entry.target;
            stop.connect_clicked(move |_| {
                if let Some(p) = weak.upgrade() {
                    p.start(Action::Stop(target));
                }
            });
            row.pack_start(&stop, false, false, 0);
            self.list.pack_start(&row, false, false, 0);
        }
        self.list.show_all();
    }
    pub fn shutdown(&self) {
        self.alive.set(false);
        if let Some(job) = self.job.borrow_mut().take() {
            job.cancel();
        }
        self.popover.popdown();
    }
    pub fn join(&self) {
        for worker in self.workers.borrow_mut().drain(..) {
            let _ = worker.join();
        }
    }
}
impl Drop for Ports {
    fn drop(&mut self) {
        self.shutdown();
        self.join();
    }
}
