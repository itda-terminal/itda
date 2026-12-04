//! Small, audited binding to the GTK 3 VTE API available on Ubuntu 22.04.
//! GTK owns widget references; C strings and async callback data have explicit lifetimes.
use anyhow::{Context, Result};
use glib::{prelude::*, translate::*};
use gtk::prelude::*;
use std::{
    ffi::{CString, c_char, c_void},
    ptr,
};
type Widget = gtk::ffi::GtkWidget;
type SpawnCallback = unsafe extern "C" fn(*mut Widget, i32, *mut glib::ffi::GError, *mut c_void);
unsafe extern "C" {
    fn vte_terminal_new() -> *mut Widget;
    fn vte_terminal_set_scrollback_lines(t: *mut Widget, n: libc::c_long);
    fn vte_terminal_set_allow_hyperlink(t: *mut Widget, b: i32);
    fn vte_terminal_set_audible_bell(t: *mut Widget, b: i32);
    fn vte_terminal_set_bold_is_bright(t: *mut Widget, b: i32);
    fn vte_terminal_set_mouse_autohide(t: *mut Widget, b: i32);
    fn vte_terminal_set_scroll_on_output(t: *mut Widget, b: i32);
    fn vte_terminal_set_scroll_on_keystroke(t: *mut Widget, b: i32);
    fn vte_terminal_set_font(t: *mut Widget, font: *const pango::ffi::PangoFontDescription);
    fn vte_terminal_set_font_scale(t: *mut Widget, scale: f64);
    fn vte_terminal_set_colors(
        t: *mut Widget,
        fg: *const gdk::ffi::GdkRGBA,
        bg: *const gdk::ffi::GdkRGBA,
        palette: *const gdk::ffi::GdkRGBA,
        len: usize,
    );
    fn vte_terminal_spawn_async(
        t: *mut Widget,
        pty: i32,
        cwd: *const c_char,
        argv: *mut *mut c_char,
        env: *mut *mut c_char,
        flags: u32,
        setup: Option<unsafe extern "C" fn(*mut c_void)>,
        data: *mut c_void,
        destroy: Option<unsafe extern "C" fn(*mut c_void)>,
        timeout: i32,
        cancel: *mut gio::ffi::GCancellable,
        callback: SpawnCallback,
        user: *mut c_void,
    );
    fn vte_terminal_copy_clipboard_format(t: *mut Widget, format: i32);
    fn vte_terminal_paste_clipboard(t: *mut Widget);
    fn vte_terminal_get_has_selection(t: *mut Widget) -> i32;
    fn vte_terminal_get_current_directory_uri(t: *mut Widget) -> *const c_char;
    fn vte_terminal_feed_child(t: *mut Widget, text: *const c_char, len: isize);
    fn vte_terminal_feed(t: *mut Widget, text: *const c_char, len: isize);
    fn vte_terminal_hyperlink_check_event(
        t: *mut Widget,
        event: *mut gdk::ffi::GdkEvent,
    ) -> *mut c_char;
    fn vte_terminal_match_check_event(
        t: *mut Widget,
        event: *mut gdk::ffi::GdkEvent,
        tag: *mut i32,
    ) -> *mut c_char;
    fn vte_regex_new_for_match(
        pattern: *const c_char,
        len: isize,
        flags: u32,
        error: *mut *mut glib::ffi::GError,
    ) -> *mut c_void;
    fn vte_regex_unref(regex: *mut c_void) -> *mut c_void;
    fn vte_terminal_match_add_regex(t: *mut Widget, regex: *mut c_void, flags: u32) -> i32;
    fn vte_terminal_match_set_cursor_name(t: *mut Widget, tag: i32, name: *const c_char);
}
#[derive(Clone)]
pub struct Terminal {
    pub widget: gtk::Widget,
    tag: i32,
}
impl Terminal {
    fn ptr(&self) -> *mut Widget {
        self.widget.to_glib_none().0
    }
    pub fn new() -> Result<Self> {
        assert!(gtk::is_initialized_main_thread());
        // SAFETY: VTE creates a floating GtkWidget; gtk-rs sinks and owns its reference.
        let widget: gtk::Widget = unsafe { from_glib_none(vte_terminal_new()) };
        widget.set_hexpand(true);
        widget.set_vexpand(true);
        widget.set_size_request(120, 60);
        let mut t = Self { widget, tag: -1 };
        let font = gio::SettingsSchemaSource::default()
            .and_then(|s| s.lookup("org.gnome.desktop.interface", true))
            .filter(|s| s.has_key("monospace-font-name"))
            .map(|schema| {
                gio::Settings::new_full(&schema, None::<&gio::SettingsBackend>, None)
                    .string("monospace-font-name")
                    .to_string()
            })
            .unwrap_or_else(|| "Mono 10".into());
        let font = pango::FontDescription::from_string(&font);
        let fg = gdk::RGBA::parse("#aaaaaa")?;
        let bg = gdk::RGBA::parse("#000000")?;
        let colors = [
            "#2e3436", "#cc0000", "#4e9a06", "#c4a000", "#3465a4", "#75507b", "#06989a", "#d3d7cf",
            "#555753", "#ef2929", "#8ae234", "#fce94f", "#729fcf", "#ad7fa8", "#34e2e2", "#eeeeec",
        ]
        .map(|s| gdk::RGBA::parse(s).unwrap());
        let palette: Vec<gdk::ffi::GdkRGBA> = colors
            .iter()
            .map(|c| unsafe { *c.to_glib_none().0 })
            .collect();
        // SAFETY: all pointers are live for these synchronous calls; VTE copies values.
        unsafe {
            vte_terminal_set_scrollback_lines(t.ptr(), 20000);
            vte_terminal_set_allow_hyperlink(t.ptr(), 1);
            vte_terminal_set_audible_bell(t.ptr(), 0);
            vte_terminal_set_bold_is_bright(t.ptr(), 0);
            vte_terminal_set_mouse_autohide(t.ptr(), 1);
            vte_terminal_set_scroll_on_output(t.ptr(), 0);
            vte_terminal_set_scroll_on_keystroke(t.ptr(), 1);
            vte_terminal_set_font(t.ptr(), font.to_glib_none().0);
            vte_terminal_set_colors(
                t.ptr(),
                fg.to_glib_none().0,
                bg.to_glib_none().0,
                palette.as_ptr(),
                palette.len(),
            );
            let pattern = CString::new(itda::links::match_pattern())?;
            let mut error = ptr::null_mut();
            let regex = vte_regex_new_for_match(pattern.as_ptr(), -1, 0x000a0400, &mut error);
            if regex.is_null() {
                return Err(from_glib_full::<_, glib::Error>(error).into());
            }
            t.tag = vte_terminal_match_add_regex(t.ptr(), regex, 0);
            vte_regex_unref(regex);
            vte_terminal_match_set_cursor_name(t.ptr(), t.tag, c"pointer".as_ptr());
        }
        Ok(t)
    }
    pub fn spawn(
        &self,
        argv: &[String],
        callback: impl FnOnce(Result<i32>) + 'static,
    ) -> Result<()> {
        type Callback = Box<dyn FnOnce(Result<i32>)>;
        unsafe extern "C" fn done(
            _: *mut Widget,
            pid: i32,
            error: *mut glib::ffi::GError,
            data: *mut c_void,
        ) {
            // SAFETY: data was allocated below and VTE invokes this completion exactly once.
            let callback = unsafe { Box::from_raw(data as *mut Callback) };
            let result = if error.is_null() && pid <= 0 {
                Err(anyhow::anyhow!("VTE returned an invalid child PID"))
            } else if error.is_null() {
                Ok(pid)
            } else {
                Err(unsafe { from_glib_none::<_, glib::Error>(error) }.into())
            };
            // Never unwind a Rust panic through a C callback.
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| callback(result))).is_err()
            {
                eprintln!("Itda: terminal callback panicked");
            }
        }
        let args: Vec<CString> = argv
            .iter()
            .map(|s| CString::new(s.as_str()))
            .collect::<std::result::Result<_, _>>()?;
        let mut ptrs: Vec<*mut c_char> = args
            .iter()
            .map(|s| s.as_ptr() as *mut _)
            .chain([ptr::null_mut()])
            .collect();
        let env = [c"TERM=xterm-256color", c"COLORTERM=truecolor"];
        let mut envptrs: Vec<*mut c_char> = env
            .iter()
            .map(|s| s.as_ptr() as *mut _)
            .chain([ptr::null_mut()])
            .collect();
        let cwd = CString::new(itda::hosts::home().to_string_lossy().as_bytes())
            .context("Invalid home directory")?;
        let data = Box::into_raw(Box::new(Box::new(callback) as Callback));
        // SAFETY: spawn_async copies argv/env/cwd before returning. Callback owns data.
        unsafe {
            vte_terminal_spawn_async(
                self.ptr(),
                0,
                cwd.as_ptr(),
                ptrs.as_mut_ptr(),
                envptrs.as_mut_ptr(),
                glib::ffi::G_SPAWN_SEARCH_PATH,
                None,
                ptr::null_mut(),
                None,
                -1,
                ptr::null_mut(),
                done,
                data as *mut _,
            );
        }
        Ok(())
    }
    pub fn copy(&self) {
        unsafe {
            vte_terminal_copy_clipboard_format(self.ptr(), 1);
        }
    }
    pub fn paste(&self) {
        unsafe {
            vte_terminal_paste_clipboard(self.ptr());
        }
    }
    pub fn run_codex(&self) {
        // Fixed command for the active shell; no remote path interpolation.
        unsafe {
            vte_terminal_feed_child(self.ptr(), c"codex\n".as_ptr(), 6);
        }
    }
    pub fn selected(&self) -> bool {
        unsafe { vte_terminal_get_has_selection(self.ptr()) != 0 }
    }
    pub fn font_scale(&self, scale: f64) {
        unsafe {
            vte_terminal_set_font_scale(self.ptr(), scale);
        }
    }
    pub fn directory(&self) -> Option<String> {
        unsafe {
            let p = vte_terminal_get_current_directory_uri(self.ptr());
            if p.is_null() {
                None
            } else {
                itda::links::terminal_directory(&std::ffi::CStr::from_ptr(p).to_string_lossy())
            }
        }
    }
    pub fn feed(&self, text: &str) {
        unsafe {
            vte_terminal_feed(self.ptr(), text.as_ptr() as *const _, text.len() as isize);
        }
    }
    pub fn link_at(&self, event: &gdk::Event) -> Option<itda::links::TerminalLink> {
        unsafe {
            let p = vte_terminal_hyperlink_check_event(self.ptr(), event.to_glib_none().0);
            if !p.is_null() {
                let s: glib::GString = from_glib_full(p);
                return itda::links::parse_terminal(&s, true);
            }
            let mut tag = -1;
            let p = vte_terminal_match_check_event(self.ptr(), event.to_glib_none().0, &mut tag);
            if p.is_null() {
                return None;
            }
            let s: glib::GString = from_glib_full(p);
            if tag == self.tag {
                itda::links::parse_terminal(&s, false)
            } else {
                None
            }
        }
    }
    pub fn on_exit(&self, f: impl Fn(i32) + 'static) {
        self.widget.connect_local("child-exited", false, move |v| {
            if let Ok(status) = v[1].get::<i32>() {
                f(status);
            }
            None
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn file_link_pattern_compiles_in_native_vte() {
        let pattern = CString::new(itda::links::match_pattern()).unwrap();
        let mut error = ptr::null_mut();
        // VTE's actual PCRE2 API works without creating a GTK widget.
        unsafe {
            let regex = vte_regex_new_for_match(pattern.as_ptr(), -1, 0x000a0400, &mut error);
            assert!(
                !regex.is_null(),
                "{}",
                if error.is_null() {
                    "No regex returned".into()
                } else {
                    from_glib_full::<_, glib::Error>(error).to_string()
                }
            );
            vte_regex_unref(regex);
        }
    }
}
