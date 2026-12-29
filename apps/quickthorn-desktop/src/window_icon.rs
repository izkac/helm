//! Give Linux taskbars native-size artwork, including for uninstalled cargo runs.

use gtk::{gdk_pixbuf::PixbufLoader, prelude::*};
use tauri::Manager;

pub fn setup(app: &tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let mut icons = Vec::new();
    for bytes in [
        include_bytes!("../icons/32x32.png").as_slice(),
        include_bytes!("../icons/64x64.png").as_slice(),
        include_bytes!("../icons/128x128.png").as_slice(),
        include_bytes!("../icons/128x128@2x.png").as_slice(),
    ] {
        let loader = PixbufLoader::with_type("png")?;
        loader.write(bytes)?;
        loader.close()?;
        icons.push(
            loader
                .pixbuf()
                .ok_or("Quickthorn window icon has no pixels")?,
        );
    }
    // Set the list on the actual GTK windows after Tauri has created them.
    // A bundle icon alone did not publish _NET_WM_ICON on Linux cargo runs.
    for window in app.webview_windows().values() {
        window.gtk_window()?.set_icon_list(&icons);
    }
    Ok(())
}
