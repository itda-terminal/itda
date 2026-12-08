use anyhow::{Context, Result, bail, ensure};
use gdk::prelude::*;
use gstreamer::{self as gst, prelude::*};
use gtk::prelude::*;
use std::{
    cell::{Cell, RefCell},
    path::Path,
    rc::Rc,
};

#[derive(Clone, Copy, Debug)]
pub enum Kind {
    Image,
    Video,
    Text,
}
impl Kind {
    pub fn for_name(name: &str) -> Option<Self> {
        let ext = Path::new(name).extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "png" | "jpg" | "jpeg" | "webp" | "bmp" | "gif" | "tif" | "tiff" => Some(Self::Image),
            "mp4" | "webm" | "mkv" | "mov" | "avi" | "m4v" | "ogv" => Some(Self::Video),
            "txt" | "log" | "md" | "json" | "yaml" | "yml" | "toml" | "csv" | "py" | "sh"
            | "xml" | "ini" | "cfg" | "out" | "err" | "js" | "jsx" | "ts" | "tsx" | "c" | "h"
            | "cpp" | "hpp" | "rs" | "go" | "java" | "jl" | "css" | "html" | "htm" | "svg"
            | "sql" | "r" | "ipynb" => Some(Self::Text),
            _ => None,
        }
    }
    pub fn limit(self) -> u64 {
        match self {
            Self::Image => 32 * 1024 * 1024,
            Self::Video => 512 * 1024 * 1024,
            Self::Text => 2 * 1024 * 1024,
        }
    }
}
pub struct Prepared {
    pub cache: tempfile::TempDir,
    pub name: String,
    pub kind: Kind,
    pub line: Option<u32>,
    pub column: Option<u32>,
}
pub struct Preview {
    pub root: gtk::Box,
    pub header: gtk::Box,
    pub close: gtk::Button,
    pub media_zoom: gtk::ToggleButton,
    title: gtk::Label,
    body: gtk::Box,
    current: RefCell<Option<Prepared>>,
    player: RefCell<Option<gst::Element>>,
    image_aspect: Cell<Option<f64>>,
    controls: RefCell<Option<(gtk::Button, gtk::Scale, gtk::Label)>>,
    paused: Cell<bool>,
    seeking: Cell<bool>,
    missing_plugins: RefCell<Vec<String>>,
}
impl Preview {
    pub fn new() -> Rc<Self> {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.style_context().add_class("preview");
        root.set_hexpand(true);
        root.set_vexpand(true);
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        header.style_context().add_class("preview-header");
        let title = gtk::Label::new(Some("Preview"));
        title.set_xalign(0.);
        title.set_ellipsize(pango::EllipsizeMode::Middle);
        title.style_context().add_class("muted");
        let close = gtk::Button::from_icon_name(Some("window-close-symbolic"), gtk::IconSize::Menu);
        close.style_context().add_class("flat");
        close.set_tooltip_text(Some("Close preview"));
        close.set_sensitive(false);
        header.pack_start(&title, true, true, 0);
        header.pack_end(&close, false, false, 0);
        let media_zoom = gtk::ToggleButton::new();
        media_zoom.set_image(Some(&gtk::Image::from_icon_name(
            Some("view-fullscreen-symbolic"),
            gtk::IconSize::Menu,
        )));
        media_zoom.style_context().add_class("flat");
        media_zoom.set_tooltip_text(Some(
            "Expand preview · Double-click the image or video to expand or restore",
        ));
        media_zoom.set_no_show_all(true);
        header.pack_end(&media_zoom, false, false, 0);
        media_zoom.connect_toggled(|button| {
            let (icon, tooltip) = if button.is_active() {
                (
                    "view-restore-symbolic",
                    "Restore split size · Double-click the image or video to restore",
                )
            } else {
                (
                    "view-fullscreen-symbolic",
                    "Expand preview · Double-click the image or video to expand or restore",
                )
            };
            button.set_image(Some(&gtk::Image::from_icon_name(
                Some(icon),
                gtk::IconSize::Menu,
            )));
            button.set_tooltip_text(Some(tooltip));
        });
        let body = gtk::Box::new(gtk::Orientation::Vertical, 4);
        body.set_hexpand(true);
        body.set_vexpand(true);
        root.pack_start(&header, false, false, 0);
        root.pack_start(&body, true, true, 0);
        let p = Rc::new(Self {
            root,
            header,
            close,
            media_zoom,
            title,
            body,
            current: RefCell::new(None),
            player: RefCell::new(None),
            image_aspect: Cell::new(None),
            controls: RefCell::new(None),
            paused: Cell::new(false),
            seeking: Cell::new(false),
            missing_plugins: RefCell::new(Vec::new()),
        });
        let weak = Rc::downgrade(&p);
        p.media_zoom.connect_toggled(move |_| {
            if let Some(p) = weak.upgrade() {
                // A portrait image can change scale without changing the pane width.
                p.body.queue_draw();
            }
        });
        p.clear();
        p
    }
    fn reset(&self) {
        self.media_zoom.set_active(false);
        self.media_zoom.hide();
        self.image_aspect.set(None);
        if let Some(player) = self.player.borrow_mut().take() {
            let _ = player.set_state(gst::State::Null);
        }
        self.controls.borrow_mut().take();
        self.missing_plugins.borrow_mut().clear();
        for c in self.body.children() {
            self.body.remove(&c);
        }
        self.current.borrow_mut().take();
    }
    pub fn clear(&self) {
        self.reset();
        self.title.set_text("Preview");
        self.close.set_sensitive(false);
        self.message(
            "Select a file to preview\nImages, videos and text · Download any regular file",
        );
    }
    fn message(&self, text: &str) {
        let label = gtk::Label::new(Some(text));
        label.set_line_wrap(true);
        label.set_max_width_chars(55);
        label.set_selectable(true);
        label.set_justify(gtk::Justification::Center);
        label.style_context().add_class("muted");
        self.body.pack_start(&label, true, true, 8);
        self.body.show_all();
    }
    pub fn loading(&self, name: &str) {
        self.reset();
        self.title.set_text(name);
        self.title.set_tooltip_text(Some(name));
        self.close.set_sensitive(true);
        self.message("Loading preview…");
    }
    pub fn error(&self, message: &str) {
        self.reset();
        self.close.set_sensitive(true);
        self.message(message);
    }
    pub fn show(self: &Rc<Self>, prepared: Prepared) -> Result<()> {
        self.reset();
        self.title.set_text(&prepared.name);
        self.title.set_tooltip_text(Some(&prepared.name));
        self.close.set_sensitive(true);
        let path = prepared.cache.path().join("preview");
        let result = match prepared.kind {
            Kind::Image => self.show_image(&path),
            Kind::Video => self.show_video(&path),
            Kind::Text => self.show_text(&path, prepared.line, prepared.column),
        };
        match result {
            Ok(()) => {
                self.current.replace(Some(prepared));
                self.body.show_all();
                Ok(())
            }
            Err(e) => {
                self.error(&format!(
                    "Cannot preview: {e:#}\nYou can still download this file."
                ));
                Err(e)
            }
        }
    }
    fn show_image(self: &Rc<Self>, path: &Path) -> Result<()> {
        let (_, width, height) =
            gdk_pixbuf::Pixbuf::file_info(path).context("Unsupported image")?;
        ensure!(
            width > 0 && height > 0 && (width as u64) * (height as u64) <= 80_000_000,
            "Image exceeds 80 megapixels"
        );
        let pixbuf = gdk_pixbuf::Pixbuf::from_file(path)?;
        self.image_aspect
            .set(Some(pixbuf.width() as f64 / pixbuf.height() as f64));
        let area = gtk::DrawingArea::new();
        area.set_hexpand(true);
        area.set_vexpand(true);
        area.set_size_request(1, 1);
        let weak = Rc::downgrade(self);
        area.connect_draw(move |area, cr| {
            let w = area.allocated_width() as f64;
            let h = area.allocated_height() as f64;
            let fit = (w / pixbuf.width() as f64).min(h / pixbuf.height() as f64);
            let expanded = weak.upgrade().is_some_and(|p| p.media_zoom.is_active());
            let scale = if expanded { fit } else { fit.min(1.0) };
            let _ = cr.save();
            cr.translate(
                (w - pixbuf.width() as f64 * scale) / 2.0,
                (h - pixbuf.height() as f64 * scale) / 2.0,
            );
            cr.scale(scale, scale);
            cr.set_source_pixbuf(&pixbuf, 0.0, 0.0);
            let _ = cr.paint();
            let _ = cr.restore();
            glib::Propagation::Proceed
        });
        self.body
            .pack_start(&self.media_clicks(&area), true, true, 0);
        self.media_zoom.show();
        Ok(())
    }
    fn show_text(&self, path: &Path, line: Option<u32>, column: Option<u32>) -> Result<()> {
        let bytes = std::fs::read(path)?;
        if bytes.contains(&0) {
            bail!("This looks like a binary file");
        }
        let text = String::from_utf8_lossy(&bytes);
        let view = gtk::TextView::new();
        view.set_editable(false);
        view.set_monospace(true);
        view.set_wrap_mode(gtk::WrapMode::None);
        view.set_left_margin(8);
        view.set_right_margin(8);
        let buffer = view.buffer().context("Missing text buffer")?;
        buffer.set_text(&text);
        let scroll = gtk::ScrolledWindow::new(None::<&gtk::Adjustment>, None::<&gtk::Adjustment>);
        scroll.add(&view);
        self.body.pack_start(&scroll, true, true, 0);
        if let Some(line) = line {
            let n = (line.saturating_sub(1) as i32).min(buffer.line_count() - 1);
            let mut iter = buffer.iter_at_line(n);
            let start = iter;
            let mut end = iter;
            end.forward_to_line_end();
            let tag = gtk::TextTag::new(None);
            tag.set_property("background", "#fff0b3");
            if let Some(table) = buffer.tag_table() {
                table.add(&tag);
                buffer.apply_tag(&tag, &start, &end);
            }
            if let Some(col) = column {
                for _ in 0..col.saturating_sub(1).min(1_000_000) {
                    if iter.ends_line() || !iter.forward_char() {
                        break;
                    }
                }
            }
            buffer.place_cursor(&iter);
            let mark = buffer
                .create_mark(None, &iter, true)
                .context("Cannot create text mark")?;
            let v = view.clone();
            glib::idle_add_local_once(move || v.scroll_to_mark(&mark, 0.15, true, 0., 0.3));
        }
        Ok(())
    }
    fn media_clicks(self: &Rc<Self>, widget: &impl IsA<gtk::Widget>) -> gtk::EventBox {
        // Share the gesture between images and videos. An input-only EventBox
        // catches clicks even if gtksink consumes its own navigation events.
        let clicks = gtk::EventBox::new();
        clicks.set_visible_window(false);
        clicks.set_above_child(true);
        clicks.add_events(gdk::EventMask::BUTTON_PRESS_MASK);
        clicks.add(widget);
        let weak = Rc::downgrade(self);
        clicks.connect_button_press_event(move |_, event| {
            if event.button() == 1
                && event.event_type() == gdk::EventType::DoubleButtonPress
                && let Some(p) = weak.upgrade()
            {
                p.media_zoom.set_active(!p.media_zoom.is_active());
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        clicks
    }
    fn show_video(self: &Rc<Self>, path: &Path) -> Result<()> {
        let player = gst::ElementFactory::make("playbin")
            .build()
            .context("Install GStreamer playback plugins")?;
        let sink = gst::ElementFactory::make("gtksink")
            .build()
            .context("Install gstreamer1.0-gtk3")?;
        let widget = sink.property::<gtk::Widget>("widget");
        widget.set_hexpand(true);
        widget.set_vexpand(true);
        // Playback controls stay outside the double-click target.
        self.body
            .pack_start(&self.media_clicks(&widget), true, true, 0);
        player.set_property("video-sink", &sink);
        player.set_property("uri", gio::File::for_path(path).uri());
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let pause = gtk::Button::with_label("Pause");
        let seek = gtk::Scale::with_range(gtk::Orientation::Horizontal, 0., 100., 1.);
        seek.set_draw_value(false);
        seek.set_hexpand(true);
        let time = gtk::Label::new(Some("0:00"));
        row.pack_start(&pause, false, false, 0);
        row.pack_start(&seek, true, true, 0);
        row.pack_end(&time, false, false, 4);
        self.body.pack_end(&row, false, false, 0);
        let weak = Rc::downgrade(self);
        pause.connect_clicked(move |_| {
            if let Some(p) = weak.upgrade() {
                p.toggle_play();
            }
        });
        let weak = Rc::downgrade(self);
        seek.connect_change_value(move |_, _, value| {
            if let Some(p) = weak.upgrade()
                && !p.seeking.get()
                && let Some(player) = p.player.borrow().as_ref()
            {
                let _ = player.seek_simple(
                    gst::SeekFlags::FLUSH | gst::SeekFlags::KEY_UNIT,
                    gst::ClockTime::from_seconds(value.max(0.) as u64),
                );
            }
            glib::Propagation::Proceed
        });
        player.set_state(gst::State::Playing)?;
        self.paused.set(false);
        self.controls.replace(Some((pause, seek, time)));
        self.player.replace(Some(player));
        self.media_zoom.show();
        Ok(())
    }
    pub fn media_geometry(&self) -> (f64, i32) {
        if let Some(aspect) = self.image_aspect.get() {
            return (aspect, self.body.allocated_height().max(1));
        }
        let player = self.player.borrow();
        let Some(player) = player.as_ref() else {
            return (16. / 9., 1);
        };
        let sink = player.property::<gst::Element>("video-sink");
        let height = sink
            .property::<gtk::Widget>("widget")
            .allocated_height()
            .max(1);
        let aspect = sink
            .static_pad("sink")
            .and_then(|pad| pad.current_caps())
            .and_then(|caps| {
                let s = caps.structure(0)?;
                let width = s.get::<i32>("width").ok()?;
                let height = s.get::<i32>("height").ok()?;
                if width <= 0 || height <= 0 {
                    return None;
                }
                let par = s
                    .get::<gst::Fraction>("pixel-aspect-ratio")
                    .ok()
                    .map(|r| r.numer() as f64 / r.denom() as f64)
                    .unwrap_or(1.);
                Some(width as f64 / height as f64 * par)
            })
            .unwrap_or(16. / 9.);
        (aspect, height)
    }
    fn toggle_play(&self) {
        if let Some(player) = self.player.borrow().as_ref() {
            let pause = !self.paused.get();
            if player
                .set_state(if pause {
                    gst::State::Paused
                } else {
                    gst::State::Playing
                })
                .is_ok()
            {
                self.paused.set(pause);
                if let Some((button, _, _)) = self.controls.borrow().as_ref() {
                    button.set_label(if pause { "Play" } else { "Pause" });
                }
            }
        }
    }
    pub fn pause(&self) {
        if !self.paused.get() {
            self.toggle_play();
        }
    }
    pub fn tick(&self) {
        let player = self.player.borrow().clone();
        let Some(player) = player else { return };
        if let Some(bus) = player.bus() {
            for msg in bus.iter() {
                match msg.view() {
                    gst::MessageView::Element(e) => {
                        if let Some(structure) = e.structure()
                            && structure.name() == "missing-plugin"
                            && let Ok(name) = structure.get::<String>("name")
                        {
                            let mut missing = self.missing_plugins.borrow_mut();
                            if !missing.contains(&name) {
                                missing.push(name);
                            }
                        }
                    }
                    gst::MessageView::Error(e) => {
                        let error = e.error();
                        let missing = self.missing_plugins.borrow().clone();
                        if error.matches(gst::CoreError::MissingPlugin)
                            || error.matches(gst::StreamError::CodecNotFound)
                            || !missing.is_empty()
                        {
                            let details = if missing.is_empty() {
                                error.to_string()
                            } else {
                                missing.join(", ")
                            };
                            self.error(&format!(
                                "Missing video playback plugin: {details}\n\n\
                                 On the local computer running Itda (Ubuntu / Debian):\n\
                                 sudo apt install gstreamer1.0-libav gstreamer1.0-plugins-bad\n\n\
                                 Restart Itda after installation and reopen the video.\n\
                                 You can still download this file."
                            ));
                        } else {
                            self.error(&format!(
                                "Playback failed: {error}\nYou can still download this file."
                            ));
                        }
                        return;
                    }
                    gst::MessageView::Eos(_) => {
                        let _ = player.seek_simple(gst::SeekFlags::FLUSH, gst::ClockTime::ZERO);
                        self.pause();
                    }
                    _ => (),
                }
            }
        }
        if let Some((_, seek, time)) = self.controls.borrow().as_ref()
            && let (Some(position), Some(duration)) = (
                player.query_position::<gst::ClockTime>(),
                player.query_duration::<gst::ClockTime>(),
            )
        {
            self.seeking.set(true);
            seek.set_range(0., duration.seconds().max(1) as f64);
            seek.set_value(position.seconds() as f64);
            self.seeking.set(false);
            time.set_text(&format!(
                "{}:{:02} / {}:{:02}",
                position.seconds() / 60,
                position.seconds() % 60,
                duration.seconds() / 60,
                duration.seconds() % 60
            ));
        }
    }
}
impl Drop for Preview {
    fn drop(&mut self) {
        if let Some(p) = self.player.get_mut().take() {
            let _ = p.set_state(gst::State::Null);
        }
    }
}
