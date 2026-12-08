use crate::{files::Files, ports::Ports, vte::Terminal};
use anyhow::Result;
use gtk::prelude::*;
use itda::{
    gpu::Gpu,
    hosts::{self, Host},
    layout::{Axis, Layout, Node},
    links::TerminalLink,
    transport::Session,
};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    rc::{Rc, Weak},
    sync::{Arc, mpsc},
    thread::JoinHandle,
    time::{Duration, Instant},
};

struct Pane {
    terminal: Terminal,
    root: gtk::Box,
    pid: Cell<i32>,
    alive: Cell<bool>,
    font: Cell<f64>,
    click: Cell<u64>,
    pressed: RefCell<Option<(TerminalLink, f64, f64)>>,
}
impl Pane {
    fn stop(&self) {
        if !self.alive.replace(false) {
            return;
        }
        self.click.set(self.click.get() + 1);
        let pid = self.pid.replace(0);
        if pid > 0 {
            // SAFETY: this PID is owned by VTE and cleared on its child-exited signal.
            unsafe {
                libc::kill(pid, libc::SIGHUP);
            }
        }
    }
}
impl Drop for Pane {
    fn drop(&mut self) {
        self.stop();
    }
}
enum Update {
    State(bool, Option<Result<Vec<Gpu>, String>>),
}
struct Workspace {
    app: Weak<App>,
    root: gtk::Box,
    stack: gtk::Stack,
    terminal_root: gtk::Box,
    status: gtk::Label,
    split_h: gtk::Button,
    split_v: gtk::Button,
    reconnect: gtk::Button,
    session: Arc<Session>,
    files: Rc<Files>,
    preview_split: Rc<crate::side_preview::SidePreview>,
    ports: Rc<Ports>,
    layout: RefCell<Layout>,
    panes: RefCell<BTreeMap<u64, Rc<Pane>>>,
    next: Cell<u64>,
    changing: Cell<bool>,
    alive: Cell<bool>,
    ready: Cell<bool>,
    gpus: RefCell<Vec<Gpu>>,
    gpu_message: RefCell<String>,
    send: mpsc::Sender<Update>,
    recv: mpsc::Receiver<Update>,
    workers: RefCell<Vec<JoinHandle<()>>>,
    busy: Cell<bool>,
    last_poll: Cell<Instant>,
}
impl Workspace {
    fn new(app: &Rc<App>, host: Host) -> Result<Rc<Self>> {
        let session = Session::with_config(host, app.config.clone())?;
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let toolbar = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        toolbar.style_context().add_class("toolbar");
        let stack = gtk::Stack::new();
        stack.set_hexpand(true);
        stack.set_vexpand(true);
        let switch = gtk::StackSwitcher::new();
        switch.set_stack(Some(&stack));
        switch.style_context().add_class("segmented");
        let split_h = button("Split ↔", "Split side by side · Ctrl+Shift+E");
        let split_v = button("Split ↕", "Split top and bottom · Ctrl+Shift+O");
        split_h.set_sensitive(false);
        split_v.set_sensitive(false);
        let zoom = button("Zoom", "Maximize active terminal · Ctrl+Shift+X");
        let codex = button(
            "Run Codex",
            "Type codex into the active terminal; use at a shell prompt",
        );
        let close = button("Close pane", "Close active terminal · Ctrl+Shift+W");
        let reconnect = button("Reconnect", "Open a new SSH session");
        reconnect.set_sensitive(false);
        let status = gtk::Label::new(Some("Authenticate in the terminal…"));
        status.set_ellipsize(pango::EllipsizeMode::End);
        status.set_xalign(0.);
        status.style_context().add_class("status");
        let ports = Ports::new(session.clone(), &status);
        toolbar.pack_start(&switch, false, false, 0);
        for b in [&split_h, &split_v, &zoom, &close, &codex] {
            toolbar.pack_start(b, false, false, 0);
        }
        toolbar.pack_end(&reconnect, false, false, 0);
        toolbar.pack_end(&ports.button, false, false, 0);
        toolbar.pack_start(&status, true, true, 4);
        let terminal_root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let files = Files::new(&app.window, session.clone());
        stack.add_titled(&terminal_root, "terminal", "Terminal");
        stack.add_titled(&files.root, "files", "Files & Preview");
        root.pack_start(&toolbar, false, false, 0);
        // Keep the file-list and preview headers aligned below one navigation row.
        root.pack_start(&files.navigation, false, false, 0);
        let content = crate::side_preview::split(&stack, &files.preview_panel);
        root.pack_start(&content.widget, true, true, 0);
        let (send, recv) = mpsc::channel();
        let w = Rc::new(Self {
            app: Rc::downgrade(app),
            root,
            stack,
            terminal_root,
            status,
            split_h,
            split_v,
            reconnect,
            session,
            files,
            preview_split: content,
            ports,
            layout: RefCell::new(Layout::new(1)),
            panes: RefCell::new(BTreeMap::new()),
            next: Cell::new(2),
            changing: Cell::new(false),
            alive: Cell::new(true),
            ready: Cell::new(false),
            gpus: RefCell::new(vec![]),
            gpu_message: RefCell::new("Authenticate in the terminal".into()),
            send,
            recv,
            workers: RefCell::new(vec![]),
            busy: Cell::new(false),
            last_poll: Cell::new(Instant::now() - Duration::from_secs(10)),
        });
        let weak = Rc::downgrade(&w);
        w.files.preview.media_zoom.connect_toggled(move |button| {
            if let Some(w) = weak.upgrade() {
                if button.is_active() {
                    let (aspect, height) = w.files.preview.media_geometry();
                    w.preview_split.expand(aspect, height);
                } else {
                    w.preview_split.restore();
                }
            }
        });
        let weak = Rc::downgrade(&w);
        codex.connect_clicked(move |_| {
            if let Some(w) = weak.upgrade() {
                let key = w.layout.borrow().active;
                let pane = w.panes.borrow().get(&key).cloned();
                if let Some(p) = pane {
                    w.stack.set_visible_child_name("terminal");
                    p.terminal.run_codex();
                    w.focus_active();
                }
            }
        });
        let pane = w.new_pane(1, false)?;
        w.panes.borrow_mut().insert(1, pane);
        w.rebuild();
        let weak = Rc::downgrade(&w);
        w.split_h.connect_clicked(move |_| {
            if let Some(w) = weak.upgrade() {
                w.split(Axis::Horizontal);
            }
        });
        let weak = Rc::downgrade(&w);
        w.split_v.connect_clicked(move |_| {
            if let Some(w) = weak.upgrade() {
                w.split(Axis::Vertical);
            }
        });
        let weak = Rc::downgrade(&w);
        zoom.connect_clicked(move |_| {
            if let Some(w) = weak.upgrade() {
                w.zoom();
            }
        });
        let weak = Rc::downgrade(&w);
        close.connect_clicked(move |_| {
            if let Some(w) = weak.upgrade() {
                w.close_pane();
            }
        });
        let weak = Rc::downgrade(&w);
        w.reconnect.connect_clicked(move |_| {
            if let Some(w) = weak.upgrade()
                && let Some(a) = w.app.upgrade()
            {
                let host = w.session.host.clone();
                a.close_workspace(&w, false);
                a.connect(host);
            }
        });
        let weak = Rc::downgrade(&w);
        w.stack.connect_visible_child_name_notify(move |stack| {
            if let Some(w) = weak.upgrade() {
                let files_active = stack.visible_child_name().as_deref() == Some("files");
                w.files.navigation.set_visible(files_active);
                if !files_active {
                    w.focus_active();
                }
            }
        });
        let weak = Rc::downgrade(&w);
        w.files.preview_panel.connect_visible_notify(move |panel| {
            if !panel.is_visible()
                && let Some(w) = weak.upgrade()
                && w.alive.get()
                && w.stack.visible_child_name().as_deref() == Some("terminal")
            {
                w.focus_active();
            }
        });
        let weak = Rc::downgrade(&w);
        glib::timeout_add_local(Duration::from_millis(100), move || {
            let Some(w) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if !w.alive.get() {
                return glib::ControlFlow::Break;
            }
            w.poll();
            glib::ControlFlow::Continue
        });
        Ok(w)
    }
    fn new_pane(self: &Rc<Self>, key: u64, reuse: bool) -> Result<Rc<Pane>> {
        let terminal = Terminal::new()?;
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        root.style_context().add_class("terminal-pane");
        root.pack_start(&terminal.widget, true, true, 0);
        let adjustment = terminal.widget.property::<gtk::Adjustment>("vadjustment");
        let scroll = gtk::Scrollbar::new(gtk::Orientation::Vertical, Some(&adjustment));
        root.pack_end(&scroll, false, false, 0);
        let p = Rc::new(Pane {
            terminal,
            root,
            pid: Cell::new(0),
            alive: Cell::new(true),
            font: Cell::new(1.),
            click: Cell::new(0),
            pressed: RefCell::new(None),
        });
        let weak = Rc::downgrade(self);
        let pane = Rc::downgrade(&p);
        p.terminal.on_exit(move |status| {
            if let Some(p) = pane.upgrade() {
                p.pid.set(0);
            }
            if let Some(w) = weak.upgrade()
                && w.alive.get()
            {
                w.status.set_text(&format!(
                    "Terminal exited ({status}). Other panes keep running."
                ));
                w.last_poll.set(Instant::now() - Duration::from_secs(10));
                w.reconnect.set_sensitive(!w.ready.get());
            }
        });
        let weak = Rc::downgrade(self);
        p.terminal.widget.connect_focus_in_event(move |_, _| {
            if let Some(w) = weak.upgrade()
                && !w.changing.get()
            {
                let _ = w.layout.borrow_mut().focus(key);
                w.visibility();
            }
            glib::Propagation::Proceed
        });
        let weak = Rc::downgrade(self);
        let pane = Rc::downgrade(&p);
        p.terminal.widget.connect_key_press_event(move |_, e| {
            use gdk::keys::constants as k;
            if let Some(w) = weak.upgrade()
                && w.app.upgrade().is_some_and(|a| a.shortcut(e))
            {
                return glib::Propagation::Stop;
            }
            if let Some(p) = pane.upgrade() {
                let state = e.state();
                let key = e.keyval().to_lower();
                if state.contains(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK) {
                    match key {
                        k::c => p.terminal.copy(),
                        k::v => p.terminal.paste(),
                        _ => return glib::Propagation::Proceed,
                    }
                    return glib::Propagation::Stop;
                }
                if state.contains(gdk::ModifierType::CONTROL_MASK) {
                    let scale = match key {
                        k::plus | k::equal => p.font.get() + 0.1,
                        k::minus => p.font.get() - 0.1,
                        k::_0 => 1.,
                        _ => return glib::Propagation::Proceed,
                    }
                    .clamp(0.5, 2.4);
                    p.font.set(scale);
                    p.terminal.font_scale(scale);
                    return glib::Propagation::Stop;
                }
            }
            glib::Propagation::Proceed
        });
        let weak = Rc::downgrade(self);
        let pane = Rc::downgrade(&p);
        p.terminal
            .widget
            .connect_button_press_event(move |_, event| {
                let (Some(w), Some(p)) = (weak.upgrade(), pane.upgrade()) else {
                    return glib::Propagation::Proceed;
                };
                p.click.set(p.click.get() + 1);
                p.pressed.borrow_mut().take();
                let _ = w.layout.borrow_mut().focus(key);
                w.visibility();
                if event.button() == 1
                    && event.event_type() == gdk::EventType::ButtonPress
                    && !event
                        .state()
                        .intersects(gdk::ModifierType::SHIFT_MASK | gdk::ModifierType::MOD1_MASK)
                    && let Some(link) = p.terminal.link_at(event)
                {
                    let (x, y) = event.position();
                    p.pressed.replace(Some((link, x, y)));
                }
                if event.button() == 3 {
                    w.context_menu(&p, event);
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
        let weak = Rc::downgrade(self);
        let pane = Rc::downgrade(&p);
        p.terminal
            .widget
            .connect_button_release_event(move |_, event| {
                let (Some(w), Some(p)) = (weak.upgrade(), pane.upgrade()) else {
                    return glib::Propagation::Proceed;
                };
                if event.button() != 1 {
                    return glib::Propagation::Proceed;
                }
                let pressed = p.pressed.borrow_mut().take();
                if let Some((link, x, y)) = pressed {
                    let (ex, ey) = event.position();
                    if !event
                        .state()
                        .intersects(gdk::ModifierType::SHIFT_MASK | gdk::ModifierType::MOD1_MASK)
                        && (x - ex).abs() <= 4.
                        && (y - ey).abs() <= 4.
                        && p.terminal.link_at(event) == Some(link.clone())
                    {
                        let generation = p.click.get();
                        let delay = gtk::Settings::default()
                            .map(|s| s.property::<i32>("gtk-double-click-time"))
                            .unwrap_or(250)
                            .max(0) as u64
                            + 20;
                        let weak = Rc::downgrade(&w);
                        let pane = Rc::downgrade(&p);
                        glib::timeout_add_local_once(Duration::from_millis(delay), move || {
                            if let (Some(w), Some(p)) = (weak.upgrade(), pane.upgrade())
                                && w.alive.get()
                                && p.alive.get()
                                && p.click.get() == generation
                                && !p.terminal.selected()
                            {
                                w.open_link(link, p.terminal.directory());
                            }
                        });
                    }
                }
                glib::Propagation::Proceed
            });
        let argv = self.session.terminal_command(reuse);
        let pane = Rc::downgrade(&p);
        glib::idle_add_local_once(move || {
            let Some(p) = pane.upgrade() else { return };
            if !p.alive.get() {
                return;
            }
            let weak = Rc::downgrade(&p);
            let result = p.terminal.spawn(&argv, move |result| {
                if let Some(p) = weak.upgrade() {
                    match result {
                        Ok(pid) => {
                            if p.alive.get() {
                                p.pid.set(pid);
                            } else {
                                unsafe {
                                    libc::kill(pid, libc::SIGHUP);
                                }
                            }
                        }
                        Err(e) => p.terminal.feed(&format!("\r\nCannot start SSH: {e:#}\r\n")),
                    }
                } else if let Ok(pid) = result {
                    unsafe {
                        libc::kill(pid, libc::SIGHUP);
                    }
                }
            });
            if let Err(e) = result {
                p.terminal.feed(&format!("\r\nCannot start SSH: {e:#}\r\n"));
            }
        });
        Ok(p)
    }
    fn context_menu(self: &Rc<Self>, p: &Rc<Pane>, event: &gdk::EventButton) {
        let menu = gtk::Menu::new();
        let link = p.terminal.link_at(event);
        if let Some(link) = link {
            let item = gtk::MenuItem::with_label(match &link {
                TerminalLink::File(_) => "Open file in preview",
                TerminalLink::Web(_) => "Forward port and open in browser",
            });
            let weak = Rc::downgrade(self);
            let directory = p.terminal.directory();
            item.connect_activate(move |_| {
                if let Some(w) = weak.upgrade() {
                    w.open_link(link.clone(), directory.clone());
                }
            });
            menu.append(&item);
        }
        for (label, copy) in [("Copy", true), ("Paste", false)] {
            let item = gtk::MenuItem::with_label(label);
            let t = p.terminal.clone();
            item.connect_activate(move |_| if copy { t.copy() } else { t.paste() });
            menu.append(&item);
        }
        for (label, axis) in [
            ("Split horizontally", Axis::Horizontal),
            ("Split vertically", Axis::Vertical),
        ] {
            let item = gtk::MenuItem::with_label(label);
            item.set_sensitive(self.ready.get());
            let weak = Rc::downgrade(self);
            item.connect_activate(move |_| {
                if let Some(w) = weak.upgrade() {
                    w.split(axis);
                }
            });
            menu.append(&item);
        }
        menu.show_all();
        menu.popup_at_pointer(Some(event));
    }
    fn open_link(self: &Rc<Self>, link: TerminalLink, directory: Option<String>) {
        if !self.ready.get() {
            self.status
                .set_text("Authenticate in the terminal before opening a link.");
            return;
        }
        match link {
            TerminalLink::File(link) => self.files.open_link(link, directory),
            TerminalLink::Web(link) => self.ports.open(link),
        }
    }
    fn rebuild(self: &Rc<Self>) {
        self.changing.set(true);
        let panes: Vec<_> = self.panes.borrow().values().cloned().collect();
        for p in panes {
            if let Some(parent) = p
                .root
                .parent()
                .and_then(|p| p.downcast::<gtk::Container>().ok())
            {
                parent.remove(&p.root);
            }
        }
        for child in self.terminal_root.children() {
            self.terminal_root.remove(&child);
        }
        let layout = self.layout.borrow().clone();
        let widget = self.build_node(&layout.root, vec![]);
        self.terminal_root.pack_start(&widget, true, true, 0);
        self.terminal_root.show_all();
        self.changing.set(false);
        self.visibility();
        self.focus_active();
    }
    fn build_node(self: &Rc<Self>, node: &Node, path: Vec<bool>) -> gtk::Widget {
        match node {
            Node::Leaf(key) => self.panes.borrow()[key].root.clone().upcast(),
            Node::Split {
                axis,
                first,
                second,
                ratio,
            } => {
                let orientation = if *axis == Axis::Horizontal {
                    gtk::Orientation::Horizontal
                } else {
                    gtk::Orientation::Vertical
                };
                let paned = gtk::Paned::new(orientation);
                let mut p1 = path.clone();
                p1.push(false);
                let mut p2 = path.clone();
                p2.push(true);
                paned.pack1(&self.build_node(first, p1), true, false);
                paned.pack2(&self.build_node(second, p2), true, false);
                let initialized = Rc::new(Cell::new(false));
                let init = initialized.clone();
                let ratio = *ratio;
                paned.connect_size_allocate(move |p, a| {
                    if !init.get() {
                        let size = if orientation == gtk::Orientation::Horizontal {
                            a.width()
                        } else {
                            a.height()
                        };
                        if size > 10 {
                            p.set_position((size as f64 * ratio) as i32);
                            init.set(true);
                        }
                    }
                });
                let weak = Rc::downgrade(self);
                paned.connect_position_notify(move |p| {
                    if let Some(w) = weak.upgrade()
                        && !w.changing.get()
                        && !w.layout.borrow().zoomed
                        && initialized.get()
                    {
                        let size = if orientation == gtk::Orientation::Horizontal {
                            p.allocated_width()
                        } else {
                            p.allocated_height()
                        };
                        if size > 0 {
                            w.layout
                                .borrow_mut()
                                .root
                                .set_ratio(&path, p.position() as f64 / size as f64);
                        }
                    }
                });
                paned.upcast()
            }
        }
    }
    fn visibility(&self) {
        if self.changing.get() {
            return;
        }
        self.changing.set(true);
        let layout = self.layout.borrow().clone();
        for (key, p) in self.panes.borrow().iter() {
            if *key == layout.active {
                p.root.style_context().add_class("active-pane");
            } else {
                p.root.style_context().remove_class("active-pane");
            }
        }
        fn show(node: &Node, widget: &gtk::Widget, zoom: Option<u64>) -> bool {
            let visible = match node {
                Node::Leaf(key) => zoom.is_none_or(|z| z == *key),
                Node::Split { first, second, .. } => {
                    if let Ok(p) = widget.clone().downcast::<gtk::Paned>() {
                        let a = p.child1().is_some_and(|c| show(first, &c, zoom));
                        let b = p.child2().is_some_and(|c| show(second, &c, zoom));
                        a || b
                    } else {
                        false
                    }
                }
            };
            widget.set_visible(visible);
            visible
        }
        if let Some(root) = self.terminal_root.children().first() {
            show(&layout.root, root, layout.zoomed.then_some(layout.active));
        }
        self.changing.set(false);
    }
    fn focus_active(&self) {
        let key = self.layout.borrow().active;
        let p = self.panes.borrow().get(&key).cloned();
        if let Some(p) = p {
            p.terminal.widget.grab_focus();
        }
    }
    fn split(self: &Rc<Self>, axis: Axis) {
        if !self.ready.get() {
            self.status
                .set_text("Authenticate in the terminal before splitting.");
            return;
        }
        let key = self.next.get();
        match self.new_pane(key, true) {
            Ok(p) => {
                self.changing.set(true);
                if self.layout.borrow_mut().split(key, axis).is_ok() {
                    self.next.set(key + 1);
                    self.panes.borrow_mut().insert(key, p);
                    self.stack.set_visible_child_name("terminal");
                    self.rebuild();
                } else {
                    self.changing.set(false);
                }
            }
            Err(e) => self.status.set_text(&e.to_string()),
        }
    }
    fn zoom(&self) {
        {
            let mut l = self.layout.borrow_mut();
            l.zoomed = !l.zoomed;
        }
        self.visibility();
        if !self.layout.borrow().zoomed {
            fn restore(node: &Node, widget: &gtk::Widget) {
                if let Node::Split {
                    axis,
                    first,
                    second,
                    ratio,
                } = node
                    && let Ok(p) = widget.clone().downcast::<gtk::Paned>()
                {
                    let size = if *axis == Axis::Horizontal {
                        p.allocated_width()
                    } else {
                        p.allocated_height()
                    };
                    p.set_position((size as f64 * ratio) as i32);
                    if let Some(c) = p.child1() {
                        restore(first, &c);
                    }
                    if let Some(c) = p.child2() {
                        restore(second, &c);
                    }
                }
            }
            self.changing.set(true);
            if let Some(root) = self.terminal_root.children().first() {
                restore(&self.layout.borrow().root, root);
            }
            self.changing.set(false);
        }
        self.focus_active();
    }
    fn close_pane(self: &Rc<Self>) {
        let Some(a) = self.app.upgrade() else { return };
        if self.panes.borrow().len() == 1 {
            a.close_workspace(self, true);
            return;
        }
        let key = self.layout.borrow().active;
        let pane = self.panes.borrow().get(&key).cloned();
        if pane.as_ref().is_some_and(|p| p.pid.get() > 0)
            && !confirm(&a.window, "Close this terminal and stop its SSH session?")
        {
            return;
        }
        self.changing.set(true);
        if self.layout.borrow_mut().close(key).is_ok() {
            let p = self.panes.borrow_mut().remove(&key);
            if let Some(p) = p {
                p.stop();
                if let Some(parent) = p
                    .root
                    .parent()
                    .and_then(|p| p.downcast::<gtk::Container>().ok())
                {
                    parent.remove(&p.root);
                }
            }
            self.rebuild();
        } else {
            self.changing.set(false);
        }
    }
    fn poll(self: &Rc<Self>) {
        for event in self.recv.try_iter() {
            match event {
                Update::State(ready, gpus) => {
                    self.busy.set(false);
                    let changed = self.ready.replace(ready) != ready;
                    self.split_h.set_sensitive(ready);
                    self.split_v.set_sensitive(ready);
                    self.reconnect.set_sensitive(!ready);
                    self.files.set_ready(ready);
                    self.ports.set_ready(ready);
                    if changed {
                        self.status.set_text(if ready {
                            "Connected"
                        } else {
                            "Disconnected · Reconnect to continue"
                        });
                    }
                    if !ready {
                        self.gpus.borrow_mut().clear();
                        self.gpu_message.replace("Not connected".into());
                    }
                    if let Some(result) = gpus {
                        match result {
                            Ok(g) => {
                                self.gpu_message.replace(if g.is_empty() {
                                    "No NVIDIA GPU detected".into()
                                } else {
                                    String::new()
                                });
                                self.gpus.replace(g);
                            }
                            Err(e) => {
                                self.gpus.borrow_mut().clear();
                                self.gpu_message.replace(e);
                            }
                        }
                    }
                    self.refresh_header();
                }
            }
        }
        let interval = if self.ready.get() {
            Duration::from_secs(5)
        } else {
            Duration::from_millis(900)
        };
        if !self.busy.get() && self.last_poll.get().elapsed() >= interval {
            self.last_poll.set(Instant::now());
            self.busy.set(true);
            let session = self.session.clone();
            let active = self
                .app
                .upgrade()
                .and_then(|a| a.active())
                .is_some_and(|w| Rc::ptr_eq(&w, self));
            let send = self.send.clone();
            self.workers.borrow_mut().push(std::thread::spawn(move || {
                let ready = session.ready();
                let gpus = if ready && active {
                    Some(session.gpus(&session.job()).map_err(|e| format!("{e:#}")))
                } else {
                    None
                };
                let _ = send.send(Update::State(ready, gpus));
            }));
        }
        self.workers.borrow_mut().retain_mut(|w| !w.is_finished());
    }
    fn refresh_header(&self) {
        let Some(a) = self.app.upgrade() else { return };
        if !a.active().is_some_and(|w| std::ptr::eq(w.as_ref(), self)) {
            return;
        }
        let gpus = self.gpus.borrow();
        if let Some(g) = gpus.first() {
            a.gpu.set_label(&format!(
                "{}{}",
                g.summary(),
                if gpus.len() > 1 {
                    format!(" · +{} GPUs", gpus.len() - 1)
                } else {
                    String::new()
                }
            ));
            a.gpu.set_tooltip_text(Some(&g.details()));
        } else {
            a.gpu.set_label(if self.ready.get() {
                "GPU · Unavailable"
            } else {
                "GPU · Not connected"
            });
            a.gpu.set_tooltip_text(Some(&self.gpu_message.borrow()));
        }
    }
    fn gpu_details(&self) {
        let Some(a) = self.app.upgrade() else { return };
        let popover = gtk::Popover::new(Some(&a.gpu));
        let box_ = gtk::Box::new(gtk::Orientation::Vertical, 8);
        box_.set_border_width(12);
        let gpus = self.gpus.borrow();
        if gpus.is_empty() {
            let l = gtk::Label::new(Some(&self.gpu_message.borrow()));
            l.set_line_wrap(true);
            l.set_max_width_chars(60);
            l.set_selectable(true);
            box_.pack_start(&l, false, false, 0);
        } else {
            for gpu in gpus.iter() {
                let label = gtk::Label::new(Some(&gpu.details()));
                label.set_xalign(0.);
                label.set_selectable(true);
                label.style_context().add_class("gpu-card");
                box_.pack_start(&label, false, false, 0);
            }
            let note = gtk::Label::new(Some(
                "Low load is an estimate, not a reservation or permission check.\nActive workspace refreshes every 5 seconds.",
            ));
            note.style_context().add_class("muted");
            box_.pack_start(&note, false, false, 0);
        }
        popover.add(&box_);
        popover.show_all();
        popover.popup();
    }
    fn shutdown(&self) {
        if !self.alive.replace(false) {
            return;
        }
        self.files.shutdown();
        self.ports.shutdown();
        for p in self.panes.borrow().values() {
            p.stop();
        }
        let session = self.session.clone();
        self.workers
            .borrow_mut()
            .push(std::thread::spawn(move || session.close()));
    }
    fn join(&self) {
        self.files.join();
        self.ports.join();
        for worker in self.workers.borrow_mut().drain(..) {
            let _ = worker.join();
        }
    }
}
impl Drop for Workspace {
    fn drop(&mut self) {
        self.shutdown();
        self.join();
    }
}

pub fn run() -> Result<()> {
    if std::env::args().any(|a| a == "--version") {
        println!("Itda {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let mut args = std::env::args_os().skip(1);
    let mut config = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--ssh-config") => {
                config =
                    Some(std::fs::canonicalize(args.next().ok_or_else(|| {
                        anyhow::anyhow!("--ssh-config requires a path")
                    })?)?);
            }
            Some("--help") | Some("-h") => {
                println!(
                    "Itda — Your remote workspace, connected.\n\
                     Usage: itda [--ssh-config PATH] [--version] [--help]\n\
                            ./run.sh [--build] [--ssh-config PATH] [--version] [--help]"
                );
                return Ok(());
            }
            _ => anyhow::bail!("Unknown argument: {}", arg.to_string_lossy()),
        }
    }
    glib::set_application_name("Itda");
    glib::set_prgname(Some("itda"));
    gtk::init().map_err(|e| anyhow::anyhow!("Cannot open a graphical display: {e}"))?;
    gstreamer::init()?;
    let css = gtk::CssProvider::new();
    css.load_from_data(include_bytes!("../assets/style.css"))?;
    if let Some(screen) = gdk::Screen::default() {
        gtk::StyleContext::add_provider_for_screen(
            &screen,
            &css,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
    let app = App::new(config);
    app.sidebar.set_no_show_all(false);
    app.window.show_all();
    app.sidebar.set_no_show_all(true);
    app.sidebar.show_all();
    app.sidebar.show();
    app.notebook.hide();
    let weak = Rc::downgrade(&app);
    glib::timeout_add_local(Duration::from_millis(250), move || {
        let Some(app) = weak.upgrade() else {
            return glib::ControlFlow::Break;
        };
        app.retired
            .borrow_mut()
            .retain(|w| !w.files.idle() || w.workers.borrow().iter().any(|h| !h.is_finished()));
        if app.stopped.get() {
            glib::ControlFlow::Break
        } else {
            glib::ControlFlow::Continue
        }
    });
    gtk::main();
    app.join();
    Ok(())
}

fn button(text: &str, tip: &str) -> gtk::Button {
    let b = gtk::Button::with_label(text);
    b.set_tooltip_text(Some(tip));
    b
}
fn message(window: &gtk::Window, text: &str) {
    let d = gtk::MessageDialog::new(
        Some(window),
        gtk::DialogFlags::MODAL,
        gtk::MessageType::Error,
        gtk::ButtonsType::Close,
        text,
    );
    d.run();
    d.close();
}
fn confirm(window: &gtk::Window, text: &str) -> bool {
    let d = gtk::MessageDialog::new(
        Some(window),
        gtk::DialogFlags::MODAL,
        gtk::MessageType::Question,
        gtk::ButtonsType::None,
        text,
    );
    d.add_buttons(&[
        ("Cancel", gtk::ResponseType::Cancel),
        ("Close", gtk::ResponseType::Accept),
    ]);
    let r = d.run();
    d.close();
    r == gtk::ResponseType::Accept
}

struct App {
    window: gtk::Window,
    sidebar: gtk::Box,
    search: gtk::SearchEntry,
    list: gtk::ListBox,
    notebook: gtk::Notebook,
    gpu: gtk::Button,
    empty: gtk::Label,
    host_status: gtk::Label,
    hosts: RefCell<Vec<Host>>,
    rows: RefCell<Vec<Host>>,
    saved: RefCell<Vec<Host>>,
    settings_ok: Cell<bool>,
    workspaces: RefCell<Vec<Rc<Workspace>>>,
    retired: RefCell<Vec<Rc<Workspace>>>,
    stopped: Cell<bool>,
    config: Option<std::path::PathBuf>,
    fullscreen: Cell<bool>,
}
impl App {
    fn new(config: Option<std::path::PathBuf>) -> Rc<Self> {
        let window = gtk::Window::new(gtk::WindowType::Toplevel);
        window.set_title("Itda");
        window.set_default_size(1280, 820);
        let header = gtk::HeaderBar::new();
        header.set_title(Some("Itda"));
        header.set_show_close_button(true);
        let sidebar_toggle = button("☰", "Toggle connections · Ctrl+Shift+B");
        header.pack_start(&sidebar_toggle);
        let gpu = button(
            "GPU · No connection",
            "GPU model, utilization and free VRAM",
        );
        gpu.style_context().add_class("gpu-indicator");
        if let Some(label) = gpu.child().and_then(|w| w.downcast::<gtk::Label>().ok()) {
            label.set_max_width_chars(48);
            label.set_ellipsize(pango::EllipsizeMode::Middle);
        }
        header.pack_end(&gpu);
        window.set_titlebar(Some(&header));
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        let sidebar = gtk::Box::new(gtk::Orientation::Vertical, 4);
        sidebar.style_context().add_class("sidebar");
        sidebar.set_size_request(215, -1);
        sidebar.set_no_show_all(true);
        let tools = gtk::Box::new(gtk::Orientation::Horizontal, 3);
        tools.style_context().add_class("toolbar");
        let add = button("+", "Add connection");
        let edit = button("Edit", "Edit saved connection");
        let remove = button("−", "Remove saved connection");
        let reload = button("↻", "Reload SSH config");
        for b in [&add, &edit, &remove, &reload] {
            tools.pack_start(b, false, false, 0);
        }
        let search = gtk::SearchEntry::new();
        search.set_placeholder_text(Some("Find a connection"));
        let list = gtk::ListBox::new();
        list.set_activate_on_single_click(true);
        let scroll = gtk::ScrolledWindow::new(None::<&gtk::Adjustment>, None::<&gtk::Adjustment>);
        scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        scroll.add(&list);
        let connect = button("Connect", "Open the selected SSH connection");
        let host_status = gtk::Label::new(None);
        host_status.set_line_wrap(true);
        host_status.set_max_width_chars(24);
        host_status.style_context().add_class("muted");
        sidebar.pack_start(&tools, false, false, 0);
        sidebar.pack_start(&search, false, false, 2);
        sidebar.pack_start(&scroll, true, true, 0);
        sidebar.pack_end(&host_status, false, false, 4);
        sidebar.pack_end(&connect, false, false, 4);
        let right = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let notebook = gtk::Notebook::new();
        notebook.set_scrollable(true);
        notebook.set_hexpand(true);
        notebook.set_vexpand(true);
        let empty = gtk::Label::new(Some(
            "Itda\n\nChoose a connection to open a terminal.\nUse your existing SSH config and keys.\n\nCtrl+Shift+E / O · Split terminals\nCtrl+Shift+X · Maximize a pane\nCtrl+Shift+B · Hide connections",
        ));
        empty.set_justify(gtk::Justification::Center);
        empty.set_vexpand(true);
        empty.style_context().add_class("muted");
        right.pack_start(&empty, true, true, 0);
        right.pack_start(&notebook, true, true, 0);
        row.pack_start(&sidebar, false, false, 0);
        row.pack_start(&right, true, true, 0);
        window.add(&row);
        let app = Rc::new(Self {
            window,
            sidebar,
            search,
            list,
            notebook,
            gpu,
            empty,
            host_status,
            hosts: RefCell::new(vec![]),
            rows: RefCell::new(vec![]),
            saved: RefCell::new(vec![]),
            settings_ok: Cell::new(true),
            workspaces: RefCell::new(vec![]),
            retired: RefCell::new(vec![]),
            stopped: Cell::new(false),
            config,
            fullscreen: Cell::new(false),
        });
        let weak = Rc::downgrade(&app);
        sidebar_toggle.connect_clicked(move |_| {
            if let Some(a) = weak.upgrade() {
                a.toggle_sidebar();
            }
        });
        let weak = Rc::downgrade(&app);
        app.search.connect_search_changed(move |_| {
            if let Some(a) = weak.upgrade() {
                a.filter_hosts();
            }
        });
        let weak = Rc::downgrade(&app);
        reload.connect_clicked(move |_| {
            if let Some(a) = weak.upgrade() {
                a.load_hosts();
            }
        });
        let weak = Rc::downgrade(&app);
        add.connect_clicked(move |_| {
            if let Some(a) = weak.upgrade() {
                a.edit_host(false);
            }
        });
        let weak = Rc::downgrade(&app);
        edit.connect_clicked(move |_| {
            if let Some(a) = weak.upgrade() {
                a.edit_host(true);
            }
        });
        let weak = Rc::downgrade(&app);
        remove.connect_clicked(move |_| {
            if let Some(a) = weak.upgrade() {
                a.remove_host();
            }
        });
        let weak = Rc::downgrade(&app);
        connect.connect_clicked(move |_| {
            if let Some(a) = weak.upgrade()
                && let Some(h) = a.selected_host()
            {
                a.connect(h);
            }
        });
        let weak = Rc::downgrade(&app);
        app.list.connect_row_activated(move |_, row| {
            if let Some(a) = weak.upgrade() {
                let host = a.rows.borrow().get(row.index() as usize).cloned();
                if let Some(h) = host {
                    a.connect(h);
                }
            }
        });
        let weak = Rc::downgrade(&app);
        app.notebook.connect_switch_page(move |_, _, page| {
            if let Some(a) = weak.upgrade() {
                let views = a.workspaces.borrow().clone();
                for (i, w) in views.iter().enumerate() {
                    if i as u32 != page {
                        w.files.preview.pause();
                    }
                }
                if let Some(w) = views.get(page as usize) {
                    w.refresh_header();
                }
            }
        });
        let weak = Rc::downgrade(&app);
        app.gpu.connect_clicked(move |_| {
            if let Some(a) = weak.upgrade()
                && let Some(w) = a.active()
            {
                w.gpu_details();
            }
        });
        let weak = Rc::downgrade(&app);
        app.window.connect_key_press_event(move |_, e| {
            if weak.upgrade().is_some_and(|a| a.shortcut(e)) {
                glib::Propagation::Stop
            } else {
                glib::Propagation::Proceed
            }
        });
        let weak = Rc::downgrade(&app);
        app.window.connect_delete_event(move |_, _| {
            if let Some(a) = weak.upgrade()
                && (a.workspaces.borrow().is_empty()
                    || confirm(&a.window, "Close Itda and disconnect all workspaces?"))
            {
                a.stop();
            }
            glib::Propagation::Stop
        });
        app.load_hosts();
        app
    }
    fn load_hosts(&self) {
        let mut errors = vec![];
        let saved = match hosts::load(&hosts::store_path()) {
            Ok(h) => {
                self.settings_ok.set(true);
                h
            }
            Err(e) => {
                self.settings_ok.set(false);
                errors.push(e.to_string());
                vec![]
            }
        };
        self.saved.replace(saved.clone());
        let mut all = saved;
        let paths = self.config.clone().map(|p| vec![p]).unwrap_or_else(|| {
            vec![
                hosts::home().join(".ssh/config"),
                "/etc/ssh/ssh_config".into(),
            ]
        });
        for path in paths {
            match hosts::discover(&path, &hosts::home()) {
                Ok(h) => {
                    for host in h {
                        if !all
                            .iter()
                            .any(|h| h.source != "saved" && h.destination == host.destination)
                        {
                            all.push(host);
                        }
                    }
                }
                Err(e) => errors.push(e.to_string()),
            }
        }
        self.host_status.set_text(&if errors.is_empty() {
            format!("{} connections · OpenSSH", all.len())
        } else {
            errors.join("\n")
        });
        self.hosts.replace(all);
        self.filter_hosts();
    }
    fn filter_hosts(&self) {
        for c in self.list.children() {
            self.list.remove(&c);
        }
        let q = self.search.text().to_lowercase();
        let rows: Vec<_> = self
            .hosts
            .borrow()
            .iter()
            .filter(|h| {
                format!("{} {}", h.name, h.destination)
                    .to_lowercase()
                    .contains(&q)
            })
            .cloned()
            .collect();
        for h in &rows {
            let row = gtk::ListBoxRow::new();
            let box_ = gtk::Box::new(gtk::Orientation::Vertical, 1);
            let name = gtk::Label::new(Some(&h.name));
            name.set_xalign(0.);
            name.set_ellipsize(pango::EllipsizeMode::End);
            name.style_context().add_class("host-title");
            let subtitle = gtk::Label::new(Some(&h.subtitle()));
            subtitle.set_xalign(0.);
            subtitle.set_ellipsize(pango::EllipsizeMode::End);
            subtitle.style_context().add_class("muted");
            box_.pack_start(&name, false, false, 2);
            box_.pack_start(&subtitle, false, false, 2);
            row.add(&box_);
            row.set_tooltip_text(Some(&h.subtitle()));
            self.list.add(&row);
        }
        self.rows.replace(rows);
        self.list.show_all();
    }
    fn selected_host(&self) -> Option<Host> {
        self.rows
            .borrow()
            .get(self.list.selected_row()?.index() as usize)
            .cloned()
    }
    fn edit_host(&self, edit: bool) {
        if !self.settings_ok.get() {
            message(
                &self.window,
                "Fix the invalid saved host settings before editing connections.",
            );
            return;
        }
        let original = if edit {
            let Some(h) = self.selected_host() else {
                return;
            };
            if h.source != "saved" {
                message(
                    &self.window,
                    "This alias comes from SSH config. Edit it in ~/.ssh/config.",
                );
                return;
            }
            Some(h)
        } else {
            None
        };
        let h = original.clone().unwrap_or_else(|| Host::new("", ""));
        let d = gtk::Dialog::with_buttons(
            Some(if edit {
                "Edit connection"
            } else {
                "Add connection"
            }),
            Some(&self.window),
            gtk::DialogFlags::MODAL,
            &[
                ("Cancel", gtk::ResponseType::Cancel),
                ("Save", gtk::ResponseType::Accept),
            ],
        );
        d.set_default_response(gtk::ResponseType::Accept);
        let grid = gtk::Grid::new();
        grid.set_row_spacing(8);
        grid.set_column_spacing(8);
        grid.set_border_width(12);
        let port = h.port.to_string();
        let values = [
            ("Name", h.name.as_str()),
            ("Host / SSH alias", h.destination.as_str()),
            ("Username", h.user.as_str()),
            ("Port", port.as_str()),
            ("SSH key (optional)", h.identity.as_str()),
        ];
        let mut entries = vec![];
        for (i, (title, value)) in values.into_iter().enumerate() {
            let label = gtk::Label::new(Some(title));
            label.set_xalign(0.);
            let e = gtk::Entry::new();
            e.set_text(value);
            e.set_activates_default(true);
            grid.attach(&label, 0, i as i32, 1, 1);
            grid.attach(&e, 1, i as i32, 1, 1);
            entries.push(e);
        }
        let error = gtk::Label::new(None);
        error.set_line_wrap(true);
        error.style_context().add_class("error");
        d.content_area().pack_start(&grid, true, true, 0);
        d.content_area().pack_start(&error, false, false, 4);
        d.show_all();
        while d.run() == gtk::ResponseType::Accept {
            let result = (|| -> Result<()> {
                let mut host = Host::new(entries[0].text().trim(), entries[1].text().trim());
                host.user = entries[2].text().trim().into();
                host.port = entries[3].text().parse()?;
                host.identity = entries[4].text().trim().into();
                host.validate()?;
                let mut saved = self.saved.borrow().clone();
                if let Some(original) = &original {
                    if let Some(index) = saved.iter().position(|h| h == original) {
                        saved[index] = host;
                    }
                } else {
                    saved.push(host);
                }
                hosts::save(&hosts::store_path(), &saved)?;
                Ok(())
            })();
            match result {
                Ok(()) => break,
                Err(e) => error.set_text(&e.to_string()),
            }
        }
        d.close();
        self.load_hosts();
    }
    fn remove_host(&self) {
        let Some(h) = self.selected_host() else {
            return;
        };
        if h.source != "saved" {
            message(&self.window, "Remove this alias from its SSH config file.");
            return;
        }
        if !self.settings_ok.get()
            || !confirm(
                &self.window,
                &format!("Remove saved connection {}?", h.name),
            )
        {
            return;
        }
        let saved: Vec<_> = self
            .saved
            .borrow()
            .iter()
            .filter(|x| *x != &h)
            .cloned()
            .collect();
        if let Err(e) = hosts::save(&hosts::store_path(), &saved) {
            message(&self.window, &e.to_string());
        }
        self.load_hosts();
    }
    fn connect(self: &Rc<Self>, host: Host) {
        let existing = self
            .workspaces
            .borrow()
            .iter()
            .position(|w| w.session.host == host);
        if let Some(i) = existing {
            self.notebook.set_current_page(Some(i as u32));
            self.sidebar.hide();
            return;
        }
        self.new_workspace(host);
    }
    fn new_workspace(self: &Rc<Self>, host: Host) {
        match Workspace::new(self, host) {
            Ok(w) => {
                let tab = gtk::Box::new(gtk::Orientation::Horizontal, 4);
                tab.pack_start(
                    &gtk::Label::new(Some(&w.session.host.name)),
                    false,
                    false,
                    0,
                );
                let close = button("×", "Close workspace");
                close.style_context().add_class("flat");
                tab.pack_start(&close, false, false, 0);
                tab.show_all();
                self.workspaces.borrow_mut().push(w.clone());
                let index = self.notebook.append_page(&w.root, Some(&tab));
                let weak = Rc::downgrade(self);
                let target = Rc::downgrade(&w);
                close.connect_clicked(move |_| {
                    if let (Some(a), Some(w)) = (weak.upgrade(), target.upgrade()) {
                        a.close_workspace(&w, true);
                    }
                });
                w.root.show_all();
                self.notebook.set_current_page(Some(index));
                self.empty.hide();
                self.notebook.show();
                self.notebook
                    .set_show_tabs(self.workspaces.borrow().len() > 1);
                self.sidebar.hide();
                w.focus_active();
            }
            Err(e) => message(&self.window, &format!("Cannot open connection: {e:#}")),
        }
    }
    fn active(&self) -> Option<Rc<Workspace>> {
        self.workspaces
            .borrow()
            .get(self.notebook.current_page()? as usize)
            .cloned()
    }
    fn close_workspace(&self, w: &Rc<Workspace>, ask: bool) {
        if ask
            && !confirm(
                &self.window,
                "Close this workspace? Its SSH terminals and transfers will stop.",
            )
        {
            return;
        }
        let index = self
            .workspaces
            .borrow()
            .iter()
            .position(|a| Rc::ptr_eq(a, w));
        if let Some(i) = index {
            let retired = self.workspaces.borrow_mut().remove(i);
            retired.shutdown();
            self.retired.borrow_mut().push(retired);
            self.notebook.remove_page(Some(i as u32));
        }
        self.notebook
            .set_show_tabs(self.workspaces.borrow().len() > 1);
        if self.workspaces.borrow().is_empty() {
            self.sidebar.show();
            self.notebook.hide();
            self.empty.show();
            self.gpu.set_label("GPU · No connection");
        } else if let Some(w) = self.active() {
            w.refresh_header();
        }
    }
    fn toggle_sidebar(&self) {
        self.sidebar.set_visible(!self.sidebar.is_visible());
    }
    fn shortcut(self: &Rc<Self>, e: &gdk::EventKey) -> bool {
        use gdk::keys::constants as k;
        let state = e.state();
        let key = e.keyval().to_lower();
        if key == k::F11 {
            let full = !self.fullscreen.get();
            self.fullscreen.set(full);
            if full {
                self.window.fullscreen();
            } else {
                self.window.unfullscreen();
            }
            return true;
        }
        if key == k::F5
            && let Some(w) = self.active()
        {
            w.files.refresh();
            return true;
        }
        if state.contains(gdk::ModifierType::CONTROL_MASK)
            && (key == k::Tab || key == k::ISO_Left_Tab)
            && let Some(w) = self.active()
        {
            w.layout
                .borrow_mut()
                .cycle(if state.contains(gdk::ModifierType::SHIFT_MASK) {
                    -1
                } else {
                    1
                });
            w.visibility();
            w.focus_active();
            return true;
        }
        if state.contains(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK) {
            if key == k::b {
                self.toggle_sidebar();
                return true;
            }
            if let Some(w) = self.active() {
                match key {
                    k::e => w.split(Axis::Horizontal),
                    k::o => w.split(Axis::Vertical),
                    k::x | k::z => w.zoom(),
                    k::w => w.close_pane(),
                    k::f => w.stack.set_visible_child_name(
                        if w.stack.visible_child_name().as_deref() == Some("files") {
                            "terminal"
                        } else {
                            "files"
                        },
                    ),
                    k::t => self.new_workspace(w.session.host.clone()),
                    _ => return false,
                }
                return true;
            }
        }
        if state.contains(gdk::ModifierType::MOD1_MASK)
            && let Some(w) = self.active()
        {
            let step = match key {
                k::Left | k::Up => -1,
                k::Right | k::Down => 1,
                _ => return false,
            };
            w.layout.borrow_mut().cycle(step);
            w.visibility();
            w.focus_active();
            return true;
        }
        false
    }
    fn stop(&self) {
        if self.stopped.replace(true) {
            return;
        }
        for w in self.workspaces.borrow().iter() {
            w.shutdown();
        }
        self.window.hide();
        gtk::main_quit();
    }
    fn join(&self) {
        for w in self
            .workspaces
            .borrow()
            .iter()
            .chain(self.retired.borrow().iter())
        {
            w.join();
        }
    }
}
