//! A persistent terminal/browser area with a collapsible preview beside it.
use gtk::prelude::*;
use std::{cell::Cell, rc::Rc};

pub struct SidePreview {
    pub widget: gtk::Paned,
    normal_width: Cell<i32>,
    expanded: Cell<bool>,
    aspect: Cell<f64>,
    chrome_height: Cell<i32>,
    pending: Cell<bool>,
    applying: Cell<bool>,
    allocation: Cell<(i32, i32)>,
}

fn expanded_width(total: i32, content_height: i32, aspect: f64, normal: i32) -> i32 {
    let aspect = if aspect.is_finite() && aspect > 0. {
        aspect
    } else {
        16. / 9.
    };
    // Keep a useful strip of the terminal visible. Very narrow windows remain
    // usable, and portrait media never shrinks the normal preview on expand.
    let remaining = (total / 5).clamp(120, 280);
    let maximum = (total - remaining).max(1);
    ((content_height.max(1) as f64 * aspect).round() as i32)
        .max(normal)
        .clamp(1, maximum)
}

impl SidePreview {
    pub fn expand(&self, aspect: f64, content_height: i32) {
        if self.expanded.replace(true) {
            return;
        }
        self.aspect.set(aspect);
        self.chrome_height
            .set((self.widget.allocated_height() - content_height).max(0));
        self.apply();
    }
    pub fn restore(&self) {
        if self.expanded.replace(false) {
            self.apply();
        }
    }
    fn apply(&self) {
        if !self.widget.child2().is_some_and(|p| p.is_visible()) {
            return;
        }
        let total = self.widget.allocated_width();
        if total <= 1 {
            self.pending.set(true);
            return;
        }
        let width = if self.expanded.get() {
            expanded_width(
                total,
                self.widget.allocated_height() - self.chrome_height.get(),
                self.aspect.get(),
                self.normal_width.get(),
            )
        } else {
            self.normal_width.get().min((total - 120).max(1))
        };
        self.applying.set(true);
        self.widget.set_position((total - width).max(0));
        self.applying.set(false);
        self.pending.set(false);
    }
}

pub fn split(main: &impl IsA<gtk::Widget>, preview: &impl IsA<gtk::Widget>) -> Rc<SidePreview> {
    let widget = gtk::Paned::new(gtk::Orientation::Horizontal);
    widget.style_context().add_class("file-split");
    widget.pack1(main, true, false);
    widget.pack2(preview, false, false);
    // show_all() on a workspace must not reopen a closed preview.
    preview.set_no_show_all(true);
    preview.hide();
    let split = Rc::new(SidePreview {
        widget,
        normal_width: Cell::new(420),
        expanded: Cell::new(false),
        aspect: Cell::new(16. / 9.),
        chrome_height: Cell::new(0),
        pending: Cell::new(false),
        applying: Cell::new(false),
        allocation: Cell::new((0, 0)),
    });

    let weak = Rc::downgrade(&split);
    preview.connect_visible_notify(move |preview| {
        if let Some(split) = weak.upgrade() {
            split.pending.set(preview.is_visible());
            if !preview.is_visible() {
                split.expanded.set(false);
            }
            split.widget.queue_resize();
        }
    });
    let weak = Rc::downgrade(&split);
    split.widget.connect_size_allocate(move |_, allocation| {
        if let Some(split) = weak.upgrade() {
            let size = (allocation.width(), allocation.height());
            let resized = split.allocation.replace(size) != size;
            if split.pending.get() || resized {
                // Refit on window resize, not every divider drag/allocation.
                split.apply();
            }
        }
    });
    let weak = Rc::downgrade(&split);
    split.widget.connect_position_notify(move |widget| {
        if let Some(split) = weak.upgrade()
            && !split.applying.get()
            && !split.pending.get()
            && !split.expanded.get()
            && widget.child2().is_some_and(|p| p.is_visible())
            && widget.is_mapped()
            && split.allocation.get() == (widget.allocated_width(), widget.allocated_height())
        {
            split
                .normal_width
                .set((widget.allocated_width() - widget.position()).max(240));
        }
    });
    split
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "Requires a graphical GTK display; run with --ignored --test-threads=1"]
    fn desktop_preview_and_download_workflows() {
        gtk::init().expect("Run this test from a graphical desktop session");
        let window = gtk::Window::new(gtk::WindowType::Toplevel);
        window.set_default_size(1100, 650);
        let terminal = gtk::Box::new(gtk::Orientation::Vertical, 0);
        terminal.add(&gtk::Label::new(Some("Existing terminal")));
        let panel = gtk::Box::new(gtk::Orientation::Vertical, 0);
        panel.set_size_request(240, -1);
        let close = gtk::Button::with_label("Close preview");
        panel.add(&close);
        panel.show_all();
        let controller = split(&terminal, &panel);
        let panes = controller.widget.clone();
        window.add(&panes);
        let weak = panel.downgrade();
        close.connect_clicked(move |_| {
            if let Some(panel) = weak.upgrade() {
                panel.hide();
            }
        });
        let settle = || {
            let until = std::time::Instant::now() + std::time::Duration::from_millis(80);
            while std::time::Instant::now() < until {
                while glib::MainContext::default().pending() {
                    glib::MainContext::default().iteration(false);
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        };
        window.show_all();
        settle();
        assert!(!panel.is_visible());
        let full = terminal.allocated_width();
        panel.show();
        settle();
        assert!(terminal.is_mapped() && panel.is_mapped());
        assert!(terminal.allocated_width() < full - 200);
        panes.set_position(panes.allocated_width() - 350);
        settle();
        let position = panes.position();
        close.emit_clicked();
        settle();
        assert!(terminal.allocated_width() >= full - 2);
        window.show_all();
        settle();
        assert!(!panel.is_visible());
        panel.show();
        settle();
        assert!((panes.position() - position).abs() <= 2);
        controller.expand(16. / 9., 540);
        settle();
        assert!(panes.position() < position - 100);
        assert!(panes.position() >= 120);
        controller.restore();
        settle();
        assert!((panes.position() - position).abs() <= 2);
        controller.expand(16. / 9., 540);
        settle();
        close.emit_clicked();
        settle();
        panel.show();
        settle();
        assert!((panes.position() - position).abs() <= 2);
        assert_eq!(panes.child1(), Some(terminal.clone().upcast()));
        assert_eq!(terminal.children().len(), 1);
        window.close();
        // All GTK checks share this thread: GTK cannot be initialized on another test thread.
        crate::files::tests::download_actions_follow_their_file_and_fit_a_narrow_preview();
        crate::files::tests::upload_actions_choose_confirm_cancel_and_ignore_stale_events();
        crate::files::tests::file_list_headers_sort_and_preserve_selection();
    }

    #[test]
    fn landscape_expansion_uses_height_and_keeps_terminal_visible() {
        assert_eq!(expanded_width(1400, 600, 16. / 9., 420), 1067);
        assert_eq!(expanded_width(1400, 600, 32. / 9., 420), 1120);
        assert_eq!(expanded_width(900, 600, 16. / 9., 420), 720);
    }

    #[test]
    fn portrait_and_small_windows_stay_within_the_available_space() {
        assert_eq!(expanded_width(1400, 900, 9. / 16., 420), 506);
        assert_eq!(expanded_width(1400, 600, 9. / 16., 420), 420);
        for width in [1, 200, 400, 800] {
            for aspect in [0., f64::NAN, f64::INFINITY, 0.1, 100.] {
                assert!((1..=width).contains(&expanded_width(width, 600, aspect, 420)));
            }
        }
    }
}
