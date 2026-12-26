//! Codes for the cameras of phones.
use slint::{Image, Rgb8Pixel, SharedPixelBuffer};

/// The text as a QR code with the margin that scanners want, one pixel per square. `None` if it is empty or too long.
pub fn code(text: &str) -> Option<Image> {
    const MARGIN: usize = 4;
    let code = qrcode::QrCode::new(text).ok().filter(|_| !text.is_empty())?;
    let (width, squares) = (code.width(), code.to_colors());
    let size = width + 2 * MARGIN;
    let mut pixels = SharedPixelBuffer::<Rgb8Pixel>::new(size as u32, size as u32);
    for (index, pixel) in pixels.make_mut_slice().iter_mut().enumerate() {
        let (x, y) = ((index % size).wrapping_sub(MARGIN), (index / size).wrapping_sub(MARGIN));
        let dark = x < width && y < width && squares[y * width + x] == qrcode::Color::Dark;
        *pixel = if dark { [0; 3] } else { [255; 3] }.into();
    }
    Some(Image::from_rgb8(pixels))
}
