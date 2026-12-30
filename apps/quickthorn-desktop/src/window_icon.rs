//! Give Linux taskbars native-size artwork, including for uninstalled cargo runs.
//!
//! Linux draws these at full canvas size, so `icons/linux` keeps a clear margin
//! that the Windows icons do not have.

use gtk::{
    gdk_pixbuf::{Pixbuf, PixbufLoader},
    prelude::*,
};
use tauri::Manager;

const ICONS: [&[u8]; 4] = [
    include_bytes!("../icons/linux/32x32.png"),
    include_bytes!("../icons/linux/64x64.png"),
    include_bytes!("../icons/linux/128x128.png"),
    include_bytes!("../icons/linux/128x128@2x.png"),
];

fn decode(bytes: &[u8]) -> Result<Pixbuf, Box<dyn std::error::Error>> {
    let loader = PixbufLoader::with_type("png")?;
    loader.write(bytes)?;
    loader.close()?;
    Ok(loader
        .pixbuf()
        .ok_or("Quickthorn window icon has no pixels")?)
}

pub fn setup(app: &tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let icons = ICONS
        .into_iter()
        .map(decode)
        .collect::<Result<Vec<_>, _>>()?;
    // Set the list on the actual GTK windows after Tauri has created them.
    // A bundle icon alone did not publish _NET_WM_ICON on Linux cargo runs.
    for window in app.webview_windows().values() {
        window.gtk_window()?.set_icon_list(&icons);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Width of the canvas, then the first and last column with solid artwork.
    fn artwork_span(bytes: &[u8]) -> (usize, usize, usize) {
        let icon = decode(bytes).expect("icon decodes");
        assert!(icon.has_alpha(), "icon needs a transparent margin");
        let (width, stride) = (icon.width() as usize, icon.rowstride() as usize);
        let pixels = icon.read_pixel_bytes();
        let solid =
            |x: &usize| (0..icon.height() as usize).any(|y| pixels[y * stride + x * 4 + 3] > 127);
        let first = (0..width).find(solid).expect("icon is visible");
        let last = (0..width).rfind(solid).expect("icon is visible");
        (width, first, last)
    }

    /// The icon filled its whole canvas and looked bigger than its neighbours
    /// on a Linux taskbar, which are drawn at 28 of 32 pixels.
    #[test]
    fn linux_icons_leave_the_same_margin_as_their_taskbar_neighbours() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let config: serde_json::Value = serde_json::from_slice(
            &std::fs::read(root.join("tauri.linux.conf.json")).expect("Linux config exists"),
        )
        .expect("Linux config is JSON");
        let bundled: Vec<Vec<u8>> = config["bundle"]["icon"]
            .as_array()
            .expect("Linux config lists its own icons")
            .iter()
            .map(|path| std::fs::read(root.join(path.as_str().expect("path"))).expect("icon"))
            .collect();

        for bytes in bundled.iter().map(Vec::as_slice).chain(ICONS) {
            let (width, first, last) = artwork_span(bytes);
            assert_eq!((first, last), (width / 16, width - width / 16 - 1));
        }
    }
}
