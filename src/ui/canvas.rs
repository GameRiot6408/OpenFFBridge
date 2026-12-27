//! Drawing with Direct2D. Everything is in logical pixels, so it looks the same on every screen.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};

use windows::Win32::Foundation::{D2DERR_RECREATE_TARGET, HMODULE, HWND};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::Threading::WaitForSingleObject;
use windows::core::{Interface, PCWSTR, Result, w};
use windows_numerics::{Matrix3x2, Vector2};

use crate::sys::Handle;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    pub const fn hex(rgb: u32) -> Self {
        Self {
            r: (rgb >> 16 & 0xFF) as f32 / 255.0,
            g: (rgb >> 8 & 0xFF) as f32 / 255.0,
            b: (rgb & 0xFF) as f32 / 255.0,
            a: 1.0,
        }
    }

    pub const fn fade(self, a: f32) -> Self {
        Self { a: self.a * a, ..self }
    }

    pub fn mix(self, other: Self, t: f32) -> Self {
        let blend = |a: f32, b: f32| a + (b - a) * t.clamp(0.0, 1.0);
        Self {
            r: blend(self.r, other.r),
            g: blend(self.g, other.g),
            b: blend(self.b, other.b),
            a: blend(self.a, other.a),
        }
    }

    const fn raw(self, alpha: f32) -> D2D1_COLOR_F {
        D2D1_COLOR_F { r: self.r, g: self.g, b: self.b, a: self.a * alpha }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

pub const fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect { x, y, w, h }
}

impl Rect {
    pub fn right(self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(self) -> f32 {
        self.y + self.h
    }

    pub fn center(self) -> (f32, f32) {
        (self.x + self.w / 2.0, self.y + self.h / 2.0)
    }

    pub fn inset(self, x: f32, y: f32) -> Self {
        rect(self.x + x, self.y + y, self.w - 2.0 * x, self.h - 2.0 * y)
    }

    pub fn shifted(self, x: f32, y: f32) -> Self {
        rect(self.x + x, self.y + y, self.w, self.h)
    }

    pub fn has(self, (x, y): (f32, f32)) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }

    fn raw(self) -> D2D_RECT_F {
        D2D_RECT_F { left: self.x, top: self.y, right: self.right(), bottom: self.bottom() }
    }
}

/// Bahnschrift, the lettering of road signs and instruments, for numbers and headlines. Segoe UI
/// for everything else. Both come with Windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Face {
    Text,
    TextBold,
    Sign,
    SignBold,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Font {
    pub face: Face,
    pub size: f32,
}

pub const fn font(face: Face, size: f32) -> Font {
    Font { face, size }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// A shape that is made once and drawn many times.
#[derive(Clone)]
pub struct Shape {
    path: ID2D1Geometry,
    steps: Vec<Step>,
}

#[derive(Clone, Copy, Debug)]
pub enum Step {
    Move(f32, f32),
    Line(f32, f32),
    /// To a point, around a circle of this radius, clockwise or not, the long way round or not.
    Arc(f32, f32, f32, bool, bool),
    Curve(f32, f32, f32, f32, f32, f32),
    Close,
}

struct Gpu {
    context: ID2D1DeviceContext,
    chain: IDXGISwapChain1,
    /// Set when the screen can take another picture. Windows 8.1 and later have it.
    ready: Option<Handle>,
    brush: ID2D1SolidColorBrush,
}

pub struct Canvas {
    window: HWND,
    factory: ID2D1Factory1,
    writer: IDWriteFactory,
    round: ID2D1StrokeStyle1,
    digits: Option<IDWriteTypography>,
    text_family: PCWSTR,
    gpu: Option<Gpu>,
    pixels: (u32, u32),
    scale: f32,
    formats: HashMap<(Face, u32, Align, bool), IDWriteTextFormat>,
    texts: HashMap<u64, (IDWriteTextLayout, u64)>,
    frame: u64,
    /// Everything is drawn this much see-through.
    pub alpha: f32,
}

const FORMAT: DXGI_FORMAT = DXGI_FORMAT_B8G8R8A8_UNORM;
const CHAIN_FLAGS: DXGI_SWAP_CHAIN_FLAG = DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT;

impl Canvas {
    pub fn new(window: HWND) -> Result<Self> {
        // SAFETY: plain creation of objects that count their own references.
        unsafe {
            let factory: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let writer: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let round = factory.CreateStrokeStyle(
                &D2D1_STROKE_STYLE_PROPERTIES1 {
                    startCap: D2D1_CAP_STYLE_ROUND,
                    endCap: D2D1_CAP_STYLE_ROUND,
                    dashCap: D2D1_CAP_STYLE_ROUND,
                    lineJoin: D2D1_LINE_JOIN_ROUND,
                    ..Default::default()
                },
                None,
            )?;
            // Digits of equal width, so changing numbers do not dance.
            let digits = writer.CreateTypography().ok();
            if let Some(digits) = &digits {
                let feature = DWRITE_FONT_FEATURE { nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES, parameter: 1 };
                let _ = digits.AddFontFeature(feature);
            }
            let has = |family: PCWSTR| {
                let mut fonts = None;
                let (mut index, mut exists) = (0, false.into());
                let _ = writer.GetSystemFontCollection(&mut fonts, false);
                fonts.is_some_and(|f| f.FindFamilyName(family, &mut index, &mut exists).is_ok()) && exists.as_bool()
            };
            let modern = w!("Segoe UI Variable Text");
            let text_family = if has(modern) { modern } else { w!("Segoe UI") };
            Ok(Self {
                window,
                factory,
                writer,
                round,
                digits,
                text_family,
                gpu: None,
                pixels: (1, 1),
                scale: 1.0,
                formats: HashMap::new(),
                texts: HashMap::new(),
                frame: 0,
                alpha: 1.0,
            })
        }
    }

    /// The window has a new size in real pixels, or moved to a screen with another scaling.
    pub fn resize(&mut self, width: u32, height: u32, scale: f32) {
        self.scale = scale;
        let pixels = (width.max(1), height.max(1));
        if pixels == self.pixels {
            return;
        }
        self.pixels = pixels;
        if let Some(gpu) = &self.gpu {
            // SAFETY: the old buffer is let go before the chain makes new ones.
            let resized = unsafe {
                gpu.context.SetTarget(None);
                gpu.chain.ResizeBuffers(0, pixels.0, pixels.1, DXGI_FORMAT_UNKNOWN, CHAIN_FLAGS)
            };
            if resized.is_err() {
                self.gpu = None;
            }
        }
    }

    pub fn size(&self) -> (f32, f32) {
        (self.pixels.0 as f32 / self.scale, self.pixels.1 as f32 / self.scale)
    }

    /// Waits until the screen can take the next picture, so none is drawn for nothing.
    pub fn wait_until_ready(&self) {
        match self.gpu.as_ref().map(|gpu| &gpu.ready) {
            // SAFETY: the handle lives as long as the chain.
            Some(Some(ready)) => _ = unsafe { WaitForSingleObject(ready.0, 100) },
            _ => std::thread::sleep(std::time::Duration::from_millis(8)),
        }
    }

    pub fn begin(&mut self, background: Color) -> Result<()> {
        if self.gpu.is_none() {
            self.gpu = Some(self.start_gpu()?);
        }
        self.frame += 1;
        self.alpha = 1.0;
        let gpu = self.gpu.as_ref().expect("made above");
        // SAFETY: the target is the next buffer of our own swap chain.
        unsafe {
            let surface: IDXGISurface = gpu.chain.GetBuffer(0)?;
            let about = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT { format: FORMAT, alphaMode: D2D1_ALPHA_MODE_IGNORE },
                dpiX: 96.0 * self.scale,
                dpiY: 96.0 * self.scale,
                bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW,
                ..Default::default()
            };
            let target = gpu.context.CreateBitmapFromDxgiSurface(&surface, Some(&about))?;
            gpu.context.SetTarget(&target);
            gpu.context.SetDpi(96.0 * self.scale, 96.0 * self.scale);
            gpu.context.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            gpu.context.BeginDraw();
            gpu.context.SetTransform(&Matrix3x2::identity());
            gpu.context.Clear(Some(&background.raw(1.0)));
        }
        Ok(())
    }

    /// Shows the picture. `false` if the graphics driver was restarted and it has to be drawn again.
    pub fn end(&mut self) -> Result<bool> {
        let Some(gpu) = &self.gpu else { return Ok(false) };
        // SAFETY: matches `begin`.
        let shown = unsafe {
            let drawn = gpu.context.EndDraw(None, None);
            gpu.context.SetTarget(None);
            drawn.and_then(|()| gpu.chain.Present(1, DXGI_PRESENT(0)).ok())
        };
        let frame = self.frame;
        if frame.is_multiple_of(256) {
            self.texts.retain(|_, (_, used)| frame - *used < 256);
        }
        match shown {
            Ok(()) => Ok(true),
            Err(e)
                if [D2DERR_RECREATE_TARGET, DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_DEVICE_RESET].contains(&e.code()) =>
            {
                self.gpu = None;
                Ok(false)
            }
            Err(e) => Err(e),
        }
    }

    fn start_gpu(&self) -> Result<Gpu> {
        let make = |kind: D3D_DRIVER_TYPE| {
            let mut device: Option<ID3D11Device> = None;
            // The graphics driver does not need threads of its own for something this small.
            let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT
                | D3D11_CREATE_DEVICE_SINGLETHREADED
                | D3D11_CREATE_DEVICE_PREVENT_INTERNAL_THREADING_OPTIMIZATIONS;
            // SAFETY: plain creation with an out pointer.
            unsafe {
                D3D11CreateDevice(
                    None,
                    kind,
                    HMODULE::default(),
                    flags,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None,
                    None,
                )?;
            }
            device.ok_or_else(windows::core::Error::empty)
        };
        // Without a working graphics driver, Windows can still draw on the processor.
        let device = make(D3D_DRIVER_TYPE_HARDWARE).or_else(|_| make(D3D_DRIVER_TYPE_WARP))?;
        // SAFETY: every object keeps what it is made from alive.
        unsafe {
            let gpu: IDXGIDevice1 = device.cast()?;
            let context = self.factory.CreateDevice(&gpu)?.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            let maker: IDXGIFactory2 = gpu.GetAdapter()?.GetParent()?;
            let about = DXGI_SWAP_CHAIN_DESC1 {
                Width: self.pixels.0,
                Height: self.pixels.1,
                Format: FORMAT,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_NONE,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                Flags: CHAIN_FLAGS.0 as u32,
                ..Default::default()
            };
            let chain = maker.CreateSwapChainForHwnd(&device, self.window, &about, None, None)?;
            let _ = maker.MakeWindowAssociation(self.window, DXGI_MWA_NO_ALT_ENTER);
            let ready = chain.cast::<IDXGISwapChain2>().ok().and_then(|chain| {
                chain.SetMaximumFrameLatency(1).ok()?;
                Some(Handle(chain.GetFrameLatencyWaitableObject()))
            });
            let brush = context.CreateSolidColorBrush(&Color::hex(0).raw(1.0), None)?;
            Ok(Gpu { context, chain, ready, brush })
        }
    }

    /// Runs one drawing call with the brush set to a colour.
    fn draw(&self, color: Color, call: impl FnOnce(&ID2D1DeviceContext, &ID2D1SolidColorBrush)) {
        if let Some(gpu) = &self.gpu
            && color.a * self.alpha > 0.002
        {
            // SAFETY: the brush belongs to this context.
            unsafe { gpu.brush.SetColor(&color.raw(self.alpha)) };
            call(&gpu.context, &gpu.brush);
        }
    }

    // -------------------------------------------------------------- Shapes

    pub fn fill(&self, r: Rect, radius: f32, color: Color) {
        // SAFETY: only values go in.
        self.draw(color, |c, b| unsafe {
            if radius <= 0.0 {
                c.FillRectangle(&r.raw(), b);
            } else {
                c.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r.raw(), radiusX: radius, radiusY: radius }, b);
            }
        });
    }

    /// A soft shadow below something that floats.
    pub fn shadow(&self, r: Rect, radius: f32, size: f32) {
        const LAYERS: i32 = 6;
        for i in 0..LAYERS {
            let grow = size * (i as f32 / LAYERS as f32) - size * 0.25;
            let r = r.inset(-grow, -grow).shifted(0.0, size * 0.35);
            self.fill(r, radius + grow.max(0.0), Color::hex(0).fade(0.075));
        }
    }

    /// An outline that stays inside the rectangle.
    pub fn outline(&self, r: Rect, radius: f32, width: f32, color: Color) {
        let r = r.inset(width / 2.0, width / 2.0);
        let radius = (radius - width / 2.0).max(0.0);
        // SAFETY: only values go in.
        self.draw(color, |c, b| unsafe {
            c.DrawRoundedRectangle(
                &D2D1_ROUNDED_RECT { rect: r.raw(), radiusX: radius, radiusY: radius },
                b,
                width,
                None,
            );
        });
    }

    pub fn dot(&self, (x, y): (f32, f32), radius: f32, color: Color) {
        let ellipse = D2D1_ELLIPSE { point: Vector2 { x, y }, radiusX: radius, radiusY: radius };
        // SAFETY: only values go in.
        self.draw(color, |c, b| unsafe { c.FillEllipse(&ellipse, b) });
    }

    pub fn ring(&self, (x, y): (f32, f32), radius: f32, width: f32, color: Color) {
        let ellipse = D2D1_ELLIPSE { point: Vector2 { x, y }, radiusX: radius, radiusY: radius };
        // SAFETY: only values go in.
        self.draw(color, |c, b| unsafe { c.DrawEllipse(&ellipse, b, width, None) });
    }

    pub fn line(&self, from: (f32, f32), to: (f32, f32), width: f32, color: Color) {
        let (from, to) = (Vector2 { x: from.0, y: from.1 }, Vector2 { x: to.0, y: to.1 });
        // SAFETY: only values go in.
        self.draw(color, |c, b| unsafe { c.DrawLine(from, to, b, width, &self.round) });
    }

    /// Part of a circle. Angles are clockwise from the top, in degrees.
    pub fn arc(&self, center: (f32, f32), radius: f32, start: f32, sweep: f32, width: f32, color: Color) {
        if sweep.abs() < 0.05 {
            return;
        }
        let at = |angle: f32| {
            let angle = angle.to_radians();
            (center.0 + radius * angle.sin(), center.1 - radius * angle.cos())
        };
        let (from, to) = (at(start), at(start + sweep));
        let steps = [Step::Move(from.0, from.1), Step::Arc(to.0, to.1, radius, sweep > 0.0, sweep.abs() > 180.0)];
        if let Some(shape) = self.shape(&steps) {
            self.stroke(&shape, width, color);
        }
    }

    pub fn shape(&self, steps: &[Step]) -> Option<Shape> {
        // SAFETY: figures are opened and closed in pairs.
        unsafe {
            let path = self.factory.CreatePathGeometry().ok()?;
            let sink = path.Open().ok()?;
            sink.SetFillMode(D2D1_FILL_MODE_ALTERNATE);
            let mut open = false;
            let mut at = (0.0, 0.0);
            for step in steps {
                match *step {
                    Step::Move(x, y) => {
                        if open {
                            sink.EndFigure(D2D1_FIGURE_END_OPEN);
                        }
                        sink.BeginFigure(Vector2 { x, y }, D2D1_FIGURE_BEGIN_FILLED);
                        open = true;
                    }
                    Step::Line(x, y) => sink.AddLine(Vector2 { x, y }),
                    Step::Arc(x, y, radius, clockwise, long) => {
                        for [a, b, end] in arc_curves(at, (x, y), radius, clockwise, long) {
                            sink.AddBezier(&D2D1_BEZIER_SEGMENT { point1: a, point2: b, point3: end });
                        }
                    }
                    Step::Curve(ax, ay, bx, by, x, y) => sink.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: Vector2 { x: ax, y: ay },
                        point2: Vector2 { x: bx, y: by },
                        point3: Vector2 { x, y },
                    }),
                    Step::Close => {
                        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
                        open = false;
                    }
                }
                if let Step::Move(x, y) | Step::Line(x, y) | Step::Arc(x, y, ..) | Step::Curve(.., x, y) = *step {
                    at = (x, y);
                }
            }
            if open {
                sink.EndFigure(D2D1_FIGURE_END_OPEN);
            }
            sink.Close().ok()?;
            Some(Shape { path: path.cast().ok()?, steps: steps.to_vec() })
        }
    }

    pub fn paint(&self, shape: &Shape, color: Color) {
        // SAFETY: the shape does not depend on a device.
        self.draw(color, |c, b| unsafe { c.FillGeometry(&shape.path, b, None) });
    }

    pub fn stroke(&self, shape: &Shape, width: f32, color: Color) {
        // SAFETY: the shape does not depend on a device.
        self.draw(color, |c, b| unsafe { c.DrawGeometry(&shape.path, b, width, &self.round) });
    }

    /// Only a part of an outline, for lines that draw themselves. `from` and `to` go from 0 to 1.
    pub fn stroke_part(&self, shape: &Shape, from: f32, to: f32, width: f32, color: Color) {
        let points = part_of(&outline(&shape.steps), from, to);
        let Some(first) = points.first() else { return };
        let steps: Vec<Step> = [Step::Move(first.0, first.1)]
            .into_iter()
            .chain(points[1..].iter().map(|p| Step::Line(p.0, p.1)))
            .collect();
        if points.len() > 1
            && let Some(part) = self.shape(&steps)
        {
            self.stroke(&part, width, color);
        }
    }

    /// A soft light on an empty background. Draw it before anything else.
    pub fn glow(&self, (x, y): (f32, f32), radius: f32, color: Color, background: Color) {
        let Some(gpu) = &self.gpu else { return };
        if color.a < 0.004 {
            return;
        }
        let stop = |position: f32, strength: f32| D2D1_GRADIENT_STOP {
            position,
            color: background.mix(Color { a: 1.0, ..color }, color.a * strength).raw(self.alpha),
        };
        let center = Vector2 { x, y };
        // SAFETY: only values go in. The brush is let go right after.
        unsafe {
            let stops = [stop(0.0, 1.0), stop(0.35, 0.72), stop(0.7, 0.2), stop(1.0, 0.0)];
            let context: &ID2D1RenderTarget = &gpu.context;
            let Ok(stops) = context.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP) else {
                return;
            };
            let about = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES {
                center,
                radiusX: radius,
                radiusY: radius,
                ..Default::default()
            };
            if let Ok(brush) = context.CreateRadialGradientBrush(&about, None, &stops) {
                context.FillEllipse(&D2D1_ELLIPSE { point: center, radiusX: radius, radiusY: radius }, &brush);
            }
        }
    }

    /// Fills with a colour that changes from one point to another. Where it is see-through, it
    /// shows `background`, not what lies below.
    pub fn blend(&self, shape: &Shape, from: (f32, f32), to: (f32, f32), colors: &[Color], background: Color) {
        let Some(gpu) = &self.gpu else { return };
        if colors.iter().all(|c| c.a * self.alpha < 0.004) {
            return;
        }
        let last = (colors.len() - 1).max(1) as f32;
        let stops: Vec<D2D1_GRADIENT_STOP> = colors
            .iter()
            .enumerate()
            .map(|(i, c)| D2D1_GRADIENT_STOP {
                position: i as f32 / last,
                color: background.mix(Color { a: 1.0, ..*c }, c.a * self.alpha).raw(1.0),
            })
            .collect();
        // SAFETY: only values go in. The brush is let go right after.
        unsafe {
            let context: &ID2D1RenderTarget = &gpu.context;
            let Ok(stops) = context.CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP) else {
                return;
            };
            let about = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                startPoint: Vector2 { x: from.0, y: from.1 },
                endPoint: Vector2 { x: to.0, y: to.1 },
            };
            if let Ok(brush) = context.CreateLinearGradientBrush(&about, None, &stops) {
                context.FillGeometry(&shape.path, &brush, None);
            }
        }
    }

    // -------------------------------------------------------------- Where things go

    /// Draws with the origin moved, turned (in degrees) and scaled.
    pub fn with(&mut self, (x, y): (f32, f32), degrees: f32, scale: f32, draw: impl FnOnce(&mut Self)) {
        let Some(context) = self.gpu.as_ref().map(|gpu| gpu.context.clone()) else { return };
        let (sin, cos) = degrees.to_radians().sin_cos();
        let turn =
            Matrix3x2 { m11: cos * scale, m12: sin * scale, m21: -sin * scale, m22: cos * scale, m31: x, m32: y };
        // SAFETY: the old transform is put back.
        unsafe {
            let mut before = Matrix3x2::identity();
            context.GetTransform(&mut before);
            context.SetTransform(&(turn * before));
            draw(self);
            context.SetTransform(&before);
        }
    }

    pub fn clipped(&mut self, r: Rect, draw: impl FnOnce(&mut Self)) {
        let Some(context) = self.gpu.as_ref().map(|gpu| gpu.context.clone()) else { return };
        // SAFETY: pushed and popped in pairs.
        unsafe {
            context.PushAxisAlignedClip(&r.raw(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            draw(self);
            context.PopAxisAlignedClip();
        }
    }

    // -------------------------------------------------------------- Text

    fn format(&mut self, font: Font, align: Align, wrap: bool) -> Option<IDWriteTextFormat> {
        let key = (font.face, font.size.to_bits(), align, wrap);
        if let Some(format) = self.formats.get(&key) {
            return Some(format.clone());
        }
        let (family, weight) = match font.face {
            Face::Text => (self.text_family, DWRITE_FONT_WEIGHT_NORMAL),
            Face::TextBold => (self.text_family, DWRITE_FONT_WEIGHT_SEMI_BOLD),
            Face::Sign => (w!("Bahnschrift"), DWRITE_FONT_WEIGHT_NORMAL),
            Face::SignBold => (w!("Bahnschrift"), DWRITE_FONT_WEIGHT_SEMI_BOLD),
        };
        // SAFETY: plain creation.
        unsafe {
            let format = self
                .writer
                .CreateTextFormat(
                    family,
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    font.size,
                    w!("en-us"),
                )
                .ok()?;
            let _ = format.SetTextAlignment(match align {
                Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            });
            if !wrap {
                let _ = format.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                let _ = format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                if let Ok(dots) = self.writer.CreateEllipsisTrimmingSign(&format) {
                    let rule =
                        DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() };
                    let _ = format.SetTrimming(&rule, &dots);
                }
            } else {
                let spacing = font.size * 1.45;
                let _ = format.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, spacing, spacing * 0.8);
            }
            self.formats.insert(key, format.clone());
            Some(format)
        }
    }

    /// Laying out text is the slowest part of a picture, so the result is kept while it is in use.
    fn layout(
        &mut self,
        text: &str,
        size: (f32, f32),
        font: Font,
        align: Align,
        wrap: bool,
    ) -> Option<IDWriteTextLayout> {
        let mut hash = DefaultHasher::new();
        (text, font.face, font.size.to_bits(), align, wrap, size.0.to_bits(), size.1.to_bits()).hash(&mut hash);
        let key = hash.finish();
        if let Some((layout, used)) = self.texts.get_mut(&key) {
            *used = self.frame;
            return Some(layout.clone());
        }
        let format = self.format(font, align, wrap)?;
        let units: Vec<u16> = text.encode_utf16().collect();
        // SAFETY: plain creation.
        let layout = unsafe {
            let layout = self.writer.CreateTextLayout(&units, &format, size.0.max(0.0), size.1.max(0.0)).ok()?;
            if let (Face::Sign | Face::SignBold, Some(digits)) = (font.face, &self.digits) {
                let all = DWRITE_TEXT_RANGE { startPosition: 0, length: units.len() as u32 };
                let _ = layout.SetTypography(digits, all);
            }
            layout
        };
        self.texts.insert(key, (layout.clone(), self.frame));
        Some(layout)
    }

    /// One line, centred from top to bottom, and cut off with dots if it does not fit.
    pub fn text(&mut self, text: &str, r: Rect, font: Font, color: Color, align: Align) {
        if let Some(layout) = self.layout(text, (r.w, r.h), font, align, false) {
            self.put(&layout, r, color);
        }
    }

    /// Several lines. Returns how high they are.
    pub fn paragraph(&mut self, text: &str, r: Rect, font: Font, color: Color, align: Align) -> f32 {
        let Some(layout) = self.layout(text, (r.w, 4096.0), font, align, true) else { return 0.0 };
        self.put(&layout, r, color);
        measure(&layout).1
    }

    pub fn width(&mut self, text: &str, font: Font) -> f32 {
        self.layout(text, (4096.0, 64.0), font, Align::Left, false).map_or(0.0, |layout| measure(&layout).0)
    }

    pub fn height(&mut self, text: &str, width: f32, font: Font) -> f32 {
        self.layout(text, (width, 4096.0), font, Align::Left, true).map_or(0.0, |layout| measure(&layout).1)
    }

    fn put(&self, layout: &IDWriteTextLayout, r: Rect, color: Color) {
        // SAFETY: only values and a live layout go in.
        self.draw(color, |c, b| unsafe {
            c.DrawTextLayout(Vector2 { x: r.x, y: r.y }, layout, b, D2D1_DRAW_TEXT_OPTIONS_NONE);
        });
    }
}

/// A part of a circle as smooth curves of at most a twelfth of a turn each.
fn arc_curves(from: (f32, f32), to: (f32, f32), radius: f32, clockwise: bool, long: bool) -> Vec<[Vector2; 3]> {
    use std::f32::consts::{FRAC_PI_6, TAU};
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let half = (dx.hypot(dy) / 2.0).max(1e-6);
    let radius = radius.max(half);
    // The middle of the circle lies beside the straight line between both ends.
    let away = (radius * radius - half * half).max(0.0).sqrt() / (2.0 * half);
    let side = if clockwise == long { 1.0 } else { -1.0 };
    let center = ((from.0 + to.0) / 2.0 + dy * away * side, (from.1 + to.1) / 2.0 - dx * away * side);
    let angle = |p: (f32, f32)| (p.1 - center.1).atan2(p.0 - center.0);
    let begin = angle(from);
    let sweep = if clockwise { (angle(to) - begin).rem_euclid(TAU) } else { -(begin - angle(to)).rem_euclid(TAU) };
    // A half turn that comes out a hair longer must not get another curve.
    let count = (sweep.abs() / FRAC_PI_6 - 0.001).ceil().max(1.0);
    let step = sweep / count;
    let reach = 4.0 / 3.0 * (step / 4.0).tan() * radius;
    (0..count as usize)
        .map(|i| {
            let (a, b) = (begin + step * i as f32, begin + step * (i + 1) as f32);
            let on = |t: f32, along: f32| Vector2 {
                x: center.0 + radius * t.cos() - along * t.sin(),
                y: center.1 + radius * t.sin() + along * t.cos(),
            };
            [on(a, reach), on(b, -reach), on(b, 0.0)]
        })
        .collect()
}

/// The first figure of a path as short straight lines.
fn outline(steps: &[Step]) -> Vec<(f32, f32)> {
    const PIECES: usize = 8;
    let mut points: Vec<(f32, f32)> = Vec::new();
    let bend = |points: &mut Vec<(f32, f32)>, a: (f32, f32), b: (f32, f32), end: (f32, f32)| {
        let from = *points.last().unwrap_or(&a);
        for i in 1..=PIECES {
            let t = i as f32 / PIECES as f32;
            let u = 1.0 - t;
            let mix = |p: f32, q: f32, r: f32, s: f32| {
                u * u * u * p + 3.0 * u * u * t * q + 3.0 * u * t * t * r + t * t * t * s
            };
            points.push((mix(from.0, a.0, b.0, end.0), mix(from.1, a.1, b.1, end.1)));
        }
    };
    for step in steps {
        match *step {
            Step::Move(..) if !points.is_empty() => break,
            Step::Move(x, y) | Step::Line(x, y) => points.push((x, y)),
            Step::Arc(x, y, radius, clockwise, long) => {
                let from = *points.last().unwrap_or(&(x, y));
                for [a, b, end] in arc_curves(from, (x, y), radius, clockwise, long) {
                    bend(&mut points, (a.x, a.y), (b.x, b.y), (end.x, end.y));
                }
            }
            Step::Curve(ax, ay, bx, by, x, y) => bend(&mut points, (ax, ay), (bx, by), (x, y)),
            Step::Close => {
                points.extend(points.first().copied());
                break;
            }
        }
    }
    points
}

/// The stretch of a line between two parts of its length.
fn part_of(points: &[(f32, f32)], from: f32, to: f32) -> Vec<(f32, f32)> {
    let between = |p: &[(f32, f32)]| (p[1].0 - p[0].0).hypot(p[1].1 - p[0].1);
    let length: f32 = points.windows(2).map(between).sum();
    let (from, to) = (from.clamp(0.0, 1.0) * length, to.clamp(0.0, 1.0) * length);
    let mut part = Vec::new();
    if to - from < 0.01 {
        return part;
    }
    let mut at = 0.0;
    for pair in points.windows(2) {
        let step = between(pair);
        let place = |t: f32| (pair[0].0 + (pair[1].0 - pair[0].0) * t, pair[0].1 + (pair[1].1 - pair[0].1) * t);
        if step > 0.0 && at + step > from && at < to {
            if part.is_empty() {
                part.push(place((from - at) / step));
            }
            part.push(place(((to - at) / step).min(1.0)));
        }
        at += step;
    }
    part
}

fn measure(layout: &IDWriteTextLayout) -> (f32, f32) {
    let mut size = DWRITE_TEXT_METRICS::default();
    // SAFETY: only fills in the structure.
    let _ = unsafe { layout.GetMetrics(&mut size) };
    (size.widthIncludingTrailingWhitespace, size.height)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arcs_go_the_way_they_are_told() {
        // From the left of a circle to its right, over the top or below it.
        for (clockwise, height) in [(true, -10.0), (false, 10.0)] {
            let curves = arc_curves((-10.0, 0.0), (10.0, 0.0), 10.0, clockwise, false);
            assert_eq!(curves.len(), 6);
            let middle = curves[2][2];
            assert!(middle.x.abs() < 0.01 && (middle.y - height).abs() < 0.01, "{middle:?}");
            assert!((curves[5][2].x - 10.0).abs() < 0.01);
        }
    }

    #[test]
    fn a_line_can_be_drawn_in_part() {
        let line = outline(&[Step::Move(0.0, 0.0), Step::Line(10.0, 0.0), Step::Line(10.0, 10.0)]);
        assert_eq!(part_of(&line, 0.25, 0.75), [(5.0, 0.0), (10.0, 0.0), (10.0, 5.0)]);
        assert_eq!(part_of(&line, 0.0, 1.0), line);
        assert!(part_of(&line, 0.5, 0.5).is_empty());
    }

    #[test]
    fn the_long_way_round_is_longer() {
        let short = arc_curves((-6.0, 8.0), (6.0, 8.0), 10.0, false, false);
        let long = arc_curves((-6.0, 8.0), (6.0, 8.0), 10.0, true, true);
        assert_eq!((short.len(), long.len()), (3, 10));
        let top = long.iter().map(|c| c[2].y).fold(f32::MAX, f32::min);
        assert!(top < -5.0, "it passes over the top");
    }
}
