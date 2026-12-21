use gpui_kit::{App, Global, component::ThemeMode};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum DockIcon {
    FollowTheme,
    Plum,
    Orange,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Icon {
    Plum,
    Orange,
}
impl Global for Icon {}

impl DockIcon {
    fn resolve(self, mode: ThemeMode) -> Icon {
        match self {
            Self::FollowTheme if mode.is_dark() => Icon::Plum,
            Self::FollowTheme | Self::Orange => Icon::Orange,
            Self::Plum => Icon::Plum,
        }
    }

    pub(super) fn apply(self, mode: ThemeMode, cx: &mut App) {
        let icon = self.resolve(mode);
        if cx.try_global::<Icon>() == Some(&icon) {
            return;
        }
        #[cfg(all(target_os = "macos", not(test)))]
        if !icon.set_dock_image() {
            eprintln!("Could not set the Tuty Dock icon to {icon:?}");
            return;
        }
        cx.set_global(icon);
    }
}

#[cfg(all(target_os = "macos", not(test)))]
impl Icon {
    fn set_dock_image(self) -> bool {
        use objc2::{AnyThread, MainThreadMarker};
        use objc2_app_kit::{NSApplication, NSImage};
        use objc2_foundation::NSData;
        let Some(main) = MainThreadMarker::new() else {
            return false;
        };
        let bytes: &[u8] = match self {
            Self::Plum => include_bytes!("../../assets/Plum.icns"),
            Self::Orange => include_bytes!("../../assets/Orange.icns"),
        };
        let Some(image) = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(bytes))
        else {
            return false;
        };
        // SAFETY: The setter receives a non-null NSImage on the AppKit main thread.
        unsafe { NSApplication::sharedApplication(main).setApplicationIconImage(Some(&image)) };
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui_kit::test]
    fn follows_mode_until_pinned(cx: &mut gpui_kit::TestAppContext) {
        cx.update(|cx| {
            for (choice, mode, expected) in [
                (DockIcon::FollowTheme, ThemeMode::Dark, Icon::Plum),
                (DockIcon::FollowTheme, ThemeMode::Light, Icon::Orange),
                (DockIcon::Plum, ThemeMode::Light, Icon::Plum),
                (DockIcon::Orange, ThemeMode::Dark, Icon::Orange),
                (DockIcon::FollowTheme, ThemeMode::Dark, Icon::Plum),
            ] {
                choice.apply(mode, cx);
                assert_eq!(*cx.global::<Icon>(), expected);
            }
        });
    }
}
