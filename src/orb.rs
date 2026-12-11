//! Gerb's accent color and app icon. A gerb is a fountain firework, so the
//! icon is a small fountain of sparks, drawn in code.

use objc2::rc::Retained;
use objc2::AllocAnyThread;
use objc2_app_kit::*;
use objc2_foundation::*;

const SPARKS: usize = 30;

/// The app's accent: no color of its own, the Mac's text color, black in
/// light mode and white in dark. Gerb used to be orange here.
pub fn ember() -> Retained<NSColor> {
    NSColor::labelColor()
}

/// The warm orange of the app icon's sparks.
fn spark() -> Retained<NSColor> {
    NSColor::colorWithSRGBRed_green_blue_alpha(1.0, 0.48, 0.14, 1.0)
}

/// A repeatable "random" number from 0 to 1 for spark `i`, so every spark
/// keeps its own direction and speed from frame to frame.
fn noise(i: usize, salt: f64) -> f64 {
    ((i as f64 * 12.9898 + salt * 78.233).sin() * 43758.5453).rem_euclid(1.0)
}

/// Where spark `i` is at `age` (0 = just launched, 1 = burnt out), as a
/// fraction of the drawing's size measured from the launch point.
fn spark_position(i: usize, age: f64) -> (f64, f64) {
    let angle = (noise(i, 1.0) - 0.5) * 1.1; // radians away from straight up
    let power = 0.7 + 0.3 * noise(i, 2.0);
    let x = angle.sin() * power * age * 0.9;
    let y = angle.cos() * power * age * 2.0 - 1.5 * age * age; // gravity bends it over
    (x, y)
}

/// Draws the fountain inside `rect`. `time` moves the sparks along.
pub fn draw_fountain(rect: NSRect, time: f64) {
    let size = rect.size.width.min(rect.size.height);
    let base = NSPoint::new(
        rect.origin.x + rect.size.width / 2.0,
        rect.origin.y + size * 0.16,
    );

    // The glow where the sparks come out.
    let glow = size * 0.22;
    let warm = spark();
    if let Some(gradient) = NSGradient::initWithStartingColor_endingColor(
        NSGradient::alloc(),
        &warm.colorWithAlphaComponent(0.6),
        &warm.colorWithAlphaComponent(0.0),
    ) {
        gradient.drawFromCenter_radius_toCenter_radius_options(
            base,
            0.0,
            base,
            glow,
            NSGradientDrawingOptions(0),
        );
    }

    for i in 0..SPARKS {
        let age = (time + noise(i, 3.0)).rem_euclid(1.0);
        let (x, y) = spark_position(i, age);
        let (tail_x, tail_y) = spark_position(i, (age - 0.08).max(0.0));
        let head = NSPoint::new(base.x + x * size, base.y + y * size);
        let tail = NSPoint::new(base.x + tail_x * size, base.y + tail_y * size);

        // Sparks start white hot and cool to orange as they fade.
        let fade = (1.0 - age).powf(0.5);
        let color = NSColor::colorWithSRGBRed_green_blue_alpha(
            1.0,
            0.95 - 0.45 * age,
            0.8 - 0.7 * age,
            fade,
        );
        color.setStroke();
        let path = NSBezierPath::bezierPath();
        path.setLineWidth((size * 0.026 * (1.0 - 0.4 * age)).max(1.2));
        path.setLineCapStyle(NSLineCapStyle::Round);
        path.moveToPoint(tail);
        path.lineToPoint(head);
        path.stroke();
    }
}

/// Writes the app icon as a PNG: the fountain on a night-sky tile.
/// `bundle.sh` calls this through `gerb --icon <file>`.
pub fn write_icon(path: &str) -> Result<(), String> {
    let side = 1024.0;
    let image = NSImage::initWithSize(NSImage::alloc(), NSSize::new(side, side));
    #[allow(deprecated)]
    image.lockFocus();

    // macOS icons are a rounded tile with a little empty space around it.
    let tile = NSRect::new(NSPoint::new(100.0, 100.0), NSSize::new(824.0, 824.0));
    let shape = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(tile, 185.0, 185.0);
    let top = NSColor::colorWithSRGBRed_green_blue_alpha(0.10, 0.12, 0.24, 1.0);
    let bottom = NSColor::colorWithSRGBRed_green_blue_alpha(0.02, 0.02, 0.06, 1.0);
    if let Some(sky) =
        NSGradient::initWithStartingColor_endingColor(NSGradient::alloc(), &bottom, &top)
    {
        sky.drawInBezierPath_angle(&shape, 90.0);
    }
    shape.addClip();
    let fountain = NSRect::new(NSPoint::new(112.0, 170.0), NSSize::new(800.0, 800.0));
    draw_fountain(fountain, 0.35);

    #[allow(deprecated)]
    image.unlockFocus();
    let tiff = image
        .TIFFRepresentation()
        .ok_or("could not render the icon")?;
    let bitmap = NSBitmapImageRep::imageRepWithData(&tiff).ok_or("could not read the icon")?;
    let png = unsafe {
        bitmap.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    }
    .ok_or("could not encode the icon")?;
    if png.writeToFile_atomically(&NSString::from_str(path), true) {
        Ok(())
    } else {
        Err(format!("could not write {path}"))
    }
}

/// A color from a hex value such as 0x181818.
fn hex(rgb: u32) -> Retained<NSColor> {
    let part = |shift: u32| f64::from((rgb >> shift) & 0xff) / 255.0;
    NSColor::colorWithSRGBRed_green_blue_alpha(part(16), part(8), part(0), 1.0)
}

/// One color for light mode and another for dark, switching with the look
/// the way the Mac's own colors do.
pub fn shade(light: u32, dark: u32) -> Retained<NSColor> {
    let (light, dark) = (hex(light), hex(dark));
    let pick = block2::RcBlock::new(
        move |appearance: std::ptr::NonNull<NSAppearance>| -> std::ptr::NonNull<NSColor> {
            // SAFETY: AppKit passes a live appearance.
            let appearance = unsafe { appearance.as_ref() };
            let names = NSArray::from_slice(&[unsafe { NSAppearanceNameAqua }, unsafe {
                NSAppearanceNameDarkAqua
            }]);
            let best = appearance.bestMatchFromAppearancesWithNames(&names);
            let is_dark = best.is_some_and(|name| &*name == unsafe { NSAppearanceNameDarkAqua });
            // The colors live as long as this block, which the color keeps.
            std::ptr::NonNull::from(if is_dark { &*dark } else { &*light })
        },
    );
    // SAFETY: the block returns a pointer to a color it owns.
    unsafe { NSColor::colorWithName_dynamicProvider(None, &pick) }
}

/// Gerb's surfaces, after the Codex app: a white or near-black window, a
/// sidebar a step apart from it, and cards a step lighter in dark mode.
pub fn window_color() -> Retained<NSColor> {
    shade(0xffffff, 0x181818)
}

pub fn sidebar_color() -> Retained<NSColor> {
    shade(0xf9f9f9, 0x1e1e1e)
}

pub fn card_color() -> Retained<NSColor> {
    shade(0xf7f7f7, 0x242424)
}

pub fn composer_color() -> Retained<NSColor> {
    shade(0xffffff, 0x2a2a2a)
}

pub fn line_color() -> Retained<NSColor> {
    shade(0xe5e5e5, 0x303030)
}

pub fn bubble_color() -> Retained<NSColor> {
    shade(0xf0f0f0, 0x2e2e2e)
}
