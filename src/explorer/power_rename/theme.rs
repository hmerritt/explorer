//! System preferences shared by Power Rename windows on the GPUI thread.
use super::*;
use std::cell::Cell;

#[derive(Clone, Copy)]
pub(super) struct Palette {
    pub text: u32,
    pub muted: u32,
    pub accent: u32,
    pub border: u32,
    pub error: u32,
    pub surface: u32,
    pub canvas: u32,
    pub footer: u32,
    pub paused: u32,
    pub primary: u32,
    pub on_primary: u32,
    pub primary_hover: u32,
    pub primary_pressed: u32,
    pub hover: u32,
    pub pressed: u32,
    pub selected: u32,
    pub selected_text: u32,
    pub subtle: u32,
    pub outline: u32,
    pub disabled: u32,
    pub info: u32,
    pub problem: u32,
    pub problem_hover: u32,
    pub warning: u32,
    pub warning_text: u32,
    pub success: u32,
    pub escape: u32,
    pub operator: u32,
    pub capture: u32,
    pub contrast: bool,
}

impl Palette {
    pub const LIGHT: Self = Self {
        text: 0x1a1a1a,
        muted: 0x616161,
        accent: 0x0067c0,
        border: 0xe1e1e1,
        error: 0xb32628,
        surface: 0xffffff,
        canvas: 0xf3f3f3,
        footer: 0xf9f9f9,
        paused: 0xfafafa,
        primary: 0x0067c0,
        on_primary: 0xffffff,
        primary_hover: 0x1976c6,
        primary_pressed: 0x3184cd,
        hover: 0xd6ebfc,
        pressed: 0xc4e0f9,
        selected: 0xe5f1fb,
        selected_text: 0x005498,
        subtle: 0xeeeeee,
        outline: 0x808080,
        disabled: 0xa1a1a1,
        info: 0xeaf4fd,
        problem: 0xfff3f2,
        problem_hover: 0xffe5e3,
        warning: 0xfff4ce,
        warning_text: 0x855700,
        success: 0x107c10,
        escape: 0x007065,
        operator: 0x874300,
        capture: 0x7540a2,
        contrast: false,
    };

    fn high(surface: u32, text: u32, primary: u32, on_primary: u32) -> Self {
        Self {
            text,
            muted: text,
            accent: text,
            border: text,
            error: text,
            surface,
            canvas: surface,
            footer: surface,
            paused: surface,
            primary,
            on_primary,
            primary_hover: primary,
            primary_pressed: primary,
            hover: surface,
            pressed: surface,
            selected: surface,
            selected_text: text,
            subtle: surface,
            outline: text,
            disabled: text,
            info: surface,
            problem: surface,
            problem_hover: surface,
            warning: surface,
            warning_text: text,
            success: text,
            escape: text,
            operator: text,
            capture: text,
            contrast: true,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Preferences {
    contrast: Option<Palette>,
    reduce_motion: bool,
}

thread_local! {
    static SYSTEM:Cell<Preferences>=Cell::new(Preferences::default());
}

pub(super) fn colors() -> Palette {
    SYSTEM.get().contrast.unwrap_or(Palette::LIGHT)
}
pub(super) fn reduce_motion() -> bool {
    SYSTEM.get().reduce_motion
}

#[cfg(all(windows, not(test)))]
fn read() -> Preferences {
    use windows::Win32::{Graphics::Gdi::*, UI::WindowsAndMessaging::*};
    use windows_sys::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
    let mut hc = HIGHCONTRASTW {
        cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    let mut animations = 1i32;
    // SAFETY: the two GET actions write to initialized, correctly sized
    // HIGHCONTRASTW and BOOL buffers. No pointer escapes this call.
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some(std::ptr::addr_of_mut!(animations).cast()),
            Default::default(),
        );
        let _ = SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            hc.cbSize,
            Some(std::ptr::addr_of_mut!(hc).cast()),
            Default::default(),
        );
    }
    let contrast = (hc.dwFlags & HCF_HIGHCONTRASTON != 0).then(|| {
        // SAFETY: GetSysColor accepts these system indices and returns COLORREF.
        let color = |index| unsafe { GetSysColor(index).swap_bytes() >> 8 };
        Palette::high(
            color(COLOR_WINDOW),
            color(COLOR_WINDOWTEXT),
            color(COLOR_HIGHLIGHT),
            color(COLOR_HIGHLIGHTTEXT),
        )
    });
    Preferences {
        contrast,
        reduce_motion: animations == 0,
    }
}

#[cfg(all(target_os = "macos", not(test)))]
fn read() -> Preferences {
    use objc::{
        class, msg_send,
        runtime::{BOOL, Object, YES},
        sel, sel_impl,
    };
    // SAFETY: NSWorkspace is queried synchronously on the GPUI main thread.
    unsafe {
        let workspace: *mut Object = msg_send![class!(NSWorkspace), sharedWorkspace];
        let motion: BOOL = msg_send![workspace, accessibilityDisplayShouldReduceMotion];
        let contrast: BOOL = msg_send![workspace, accessibilityDisplayShouldIncreaseContrast];
        Preferences {
            reduce_motion: motion == YES,
            contrast: (contrast == YES).then(|| Palette::high(0xffffff, 0, 0, 0xffffff)),
        }
    }
}

#[cfg(all(target_os = "linux", not(test)))]
fn read() -> Preferences {
    // Desktop queries run off the UI thread. A missing schema leaves the
    // Explorer defaults in effect.
    let setting = |schema: &str, key: &str| {
        let result = std::process::Command::new("gsettings")
            .args(["get", schema, key])
            .output()
            .ok()?;
        result
            .status
            .success()
            .then(|| String::from_utf8_lossy(&result.stdout).trim().to_owned())
    };
    let theme = std::env::var("GTK_THEME")
        .ok()
        .or_else(|| setting("org.gnome.desktop.interface", "gtk-theme"))
        .unwrap_or_default()
        .to_lowercase();
    let high = theme.contains("highcontrast")
        || setting("org.gnome.desktop.a11y.interface", "high-contrast").as_deref() == Some("true");
    Preferences {
        contrast: high.then(|| {
            if theme.contains("inverse") {
                Palette::high(0, 0xffffff, 0xffffff, 0)
            } else {
                Palette::high(0xffffff, 0, 0, 0xffffff)
            }
        }),
        reduce_motion: setting("org.gnome.desktop.interface", "enable-animations").as_deref()
            == Some("false"),
    }
}

impl PowerRename {
    pub fn motion(&self) -> bool {
        self.table.motion && !reduce_motion()
    }

    #[cfg(not(test))]
    pub fn refresh_preferences(&mut self, cx: &mut Context<Self>) {
        #[cfg(not(target_os = "linux"))]
        self.apply_preferences(read(), cx);
        #[cfg(target_os = "linux")]
        cx.spawn(async move |this, cx| {
            let preferences = cx.background_executor().spawn(async { read() }).await;
            let _ = this.update(cx, |this, cx| this.apply_preferences(preferences, cx));
        })
        .detach();
    }
    #[cfg(not(test))]
    fn apply_preferences(&mut self, preferences: Preferences, cx: &mut Context<Self>) {
        SYSTEM.set(preferences);
        if !self.motion() {
            self.transition = None;
        }
        cx.notify();
    }
}

#[test]
fn high_contrast_and_motion_are_independent() {
    let saved = SYSTEM.get();
    SYSTEM.set(Preferences {
        contrast: None,
        reduce_motion: true,
    });
    assert!(reduce_motion() && !colors().contrast);
    for (paper, ink) in [(0, 0xffffff), (0xffffff, 0)] {
        let palette = Palette::high(paper, ink, ink, paper);
        assert_ne!(palette.surface, palette.text);
        assert_ne!(palette.on_primary, palette.primary);
        assert_eq!(palette.text, palette.warning_text);
        assert_eq!(palette.text, palette.border);
        assert_eq!(palette.text, palette.error);
        SYSTEM.set(Preferences {
            contrast: Some(palette),
            reduce_motion: false,
        });
        assert!(!reduce_motion() && colors().contrast);
        assert_eq!(input_colors().text, ink);
    }
    SYSTEM.set(saved);
}

pub(super) fn input_colors() -> super::super::remote_dialog::InputColors {
    let p = colors();
    super::super::remote_dialog::InputColors {
        surface: p.surface,
        text: p.text,
        muted: p.muted,
        error: p.error,
        selection: if p.contrast {
            p.text << 8 | 0x44
        } else {
            0x0078d744
        },
    }
}
