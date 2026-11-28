//! A profile picture from a file: the system's own Open dialog, and the 256-pixel square JPEG the account keeps.
//! As Noctorium Rust does it.

/// The system's own Open dialog for a picture: the file chosen, or None when it was cancelled or there is no dialog.
/// Blocking: run it off the window's thread.
// shortcut: the system's dialog through its own scripting (PowerShell, AppleScript, zenity or kdialog) rather than a
// dialog crate; switch to rfd if a Linux desktop without zenity or kdialog turns out to matter.
pub fn pick() -> Option<std::path::PathBuf> {
    use std::process::Command;
    let tries: Vec<Command> = if cfg!(windows) {
        let mut c = Command::new("powershell");
        c.args([
            "-NoProfile",
            "-STA",
            "-Command",
            "Add-Type -AssemblyName System.Windows.Forms; $d = New-Object System.Windows.Forms.OpenFileDialog; \
             $d.Filter = 'Pictures|*.jpg;*.jpeg;*.png'; if ($d.ShowDialog() -eq 'OK') { $d.FileName }",
        ]);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: no console flashing up behind the dialog
        }
        vec![c]
    } else if cfg!(target_os = "macos") {
        let mut c = Command::new("osascript");
        c.args(["-e", "POSIX path of (choose file of type {\"public.image\"} with prompt \"Choose a picture\")"]);
        vec![c]
    } else {
        let mut zenity = Command::new("zenity");
        zenity.args([
            "--file-selection",
            "--title=Choose a picture",
            "--file-filter=*.jpg *.jpeg *.png",
        ]);
        let mut kdialog = Command::new("kdialog");
        kdialog.args(["--getopenfilename", ".", "*.jpg *.jpeg *.png"]);
        vec![zenity, kdialog]
    };
    for mut command in tries {
        let Ok(out) = command.output() else { continue };
        let path = String::from_utf8_lossy(&out.stdout).trim().to_string();
        return (!path.is_empty()).then(|| path.into());
    }
    None
}

/// A picture as the account keeps one: the middle square of it, 256 pixels across, as a JPEG.
pub fn avatar_jpeg(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let picture = image::load_from_memory(bytes)
        .map_err(|_| "That is not a picture this can read (JPEG or PNG).".to_string())?;
    let side = picture.width().min(picture.height());
    let square = picture.crop_imm(
        (picture.width() - side) / 2,
        (picture.height() - side) / 2,
        side,
        side,
    );
    let small = square
        .resize_exact(256, 256, image::imageops::FilterType::Lanczos3)
        .to_rgb8();
    let mut out = std::io::Cursor::new(Vec::new());
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 88)
        .encode_image(&small)
        .map_err(|e| e.to_string())?;
    Ok(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wide_picture_becomes_its_middle_square() {
        let wide = image::RgbImage::from_pixel(400, 200, image::Rgb([180, 124, 255]));
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(wide)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let jpeg = avatar_jpeg(png.get_ref()).unwrap();
        let back = image::load_from_memory(&jpeg).unwrap();
        assert_eq!((back.width(), back.height()), (256, 256));
        assert!(avatar_jpeg(b"not a picture").is_err());
    }
}
