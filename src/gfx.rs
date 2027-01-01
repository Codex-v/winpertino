//! Composition + Direct2D plumbing shared by the dock and the top bar.
use windows::{
    Foundation::Size,
    Graphics::DirectX::{DirectXAlphaMode, DirectXPixelFormat},
    System::DispatcherQueueController,
    UI::{Color, Composition::{Desktop::DesktopWindowTarget, *}},
    Win32::{
        Foundation::*,
        Graphics::{
            Direct2D::{Common::*, *},
            Direct3D::*,
            DirectWrite::*,
            Direct3D11::*,
            Dwm::*,
            Dxgi::{Common::*, IDXGIDevice},
            Gdi::*,
        },
        System::WinRT::{Composition::*, *},
        UI::Shell::*,
    },
    core::*,
};
use windows_numerics::{Matrix3x2, Vector2};

pub struct Gfx {
    pub comp: Compositor,
    device: CompositionGraphicsDevice,
    dwrite: IDWriteFactory,
    _queue: DispatcherQueueController,
}

pub fn rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
    Color { A: a, R: r, G: g, B: b }
}

impl Gfx {
    pub fn new() -> Result<Gfx> {
        unsafe {
            let queue = CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_STA,
            })?;
            let mut d3d = None;
            D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut d3d), None, None)?;
            let dxgi: IDXGIDevice = d3d.unwrap().cast()?;
            let d2d = D2D1CreateDevice(&dxgi, None)?;
            let comp = Compositor::new()?;
            let device = comp.cast::<ICompositorInterop>()?.CreateGraphicsDevice(&d2d)?;
            Ok(Gfx { comp, device, dwrite: DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?, _queue: queue })
        }
    }

    /// Attach an empty visual tree to a WS_EX_NOREDIRECTIONBITMAP window.
    pub fn attach(&self, hwnd: HWND) -> Result<(DesktopWindowTarget, ContainerVisual)> { self.attach_at(hwnd, true) }
    /// The same, but underneath window thumbnails.
    pub fn attach_below(&self, hwnd: HWND) -> Result<(DesktopWindowTarget, ContainerVisual)> { self.attach_at(hwnd, false) }
    fn attach_at(&self, hwnd: HWND, top: bool) -> Result<(DesktopWindowTarget, ContainerVisual)> {
        unsafe {
            let on = BOOL(1);
            DwmSetWindowAttribute(hwnd, DWMWA_USE_HOSTBACKDROPBRUSH, &on as *const _ as _, 4)?;
            let target = self.comp.cast::<ICompositorDesktopInterop>()?.CreateDesktopWindowTarget(hwnd, top)?;
            let root = self.comp.CreateContainerVisual()?;
            target.SetRoot(&root)?;
            Ok((target, root))
        }
    }

    /// Draw once with Direct2D into a surface the compositor can then move and scale.
    pub fn draw(&self, w: f32, h: f32, f: impl FnOnce(&ID2D1DeviceContext) -> Result<()>) -> Result<CompositionSurfaceBrush> {
        unsafe {
            let surface = self.device.CreateDrawingSurface(Size { Width: w, Height: h },
                DirectXPixelFormat::B8G8R8A8UIntNormalized, DirectXAlphaMode::Premultiplied)?;
            let interop: ICompositionDrawingSurfaceInterop = surface.cast()?;
            let mut off = POINT::default();
            let dc: ID2D1DeviceContext = interop.BeginDraw(None, &mut off)?;
            dc.SetDpi(96.0, 96.0);
            dc.SetTransform(&Matrix3x2::translation(off.x as f32, off.y as f32));
            dc.Clear(Some(&D2D1_COLOR_F::default()));
            let drawn = f(&dc);
            interop.EndDraw()?; // always close the surface, even if drawing failed
            drawn?;
            self.comp.CreateSurfaceBrushWithSurface(&surface)
        }
    }

    /// Laid-out single line of text and its width.
    pub fn text(&self, s: &str, font: PCWSTR, size: f32, bold: bool, max: f32) -> Result<(IDWriteTextLayout, f32)> {
        unsafe {
            let weight = if bold { DWRITE_FONT_WEIGHT_BOLD } else { DWRITE_FONT_WEIGHT_NORMAL };
            let fmt = self.dwrite.CreateTextFormat(font, None, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!(""))?;
            fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            fmt.SetTrimming(&DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() },
                &self.dwrite.CreateEllipsisTrimmingSign(&fmt)?)?;
            let wide: Vec<u16> = s.encode_utf16().collect();
            let layout = self.dwrite.CreateTextLayout(&wide, &fmt, max, 100.0)?;
            let mut m = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut m)?;
            Ok((layout, m.widthIncludingTrailingWhitespace.min(max)))
        }
    }

    pub fn icon(&self, path: &str, px: f32) -> Result<CompositionSurfaceBrush> {
        let (w, h, bits) = icon_pixels(path)?;
        self.draw(px, px, |dc| Gfx::bitmap(dc, w, h, &bits, 0.0, 0.0, px))
    }

    /// Draw premultiplied BGRA pixels as a square, inside a `draw` call.
    pub fn bitmap(dc: &ID2D1DeviceContext, w: u32, h: u32, bits: &[u8], x: f32, y: f32, px: f32) -> Result<()> {
        unsafe {
            let props = D2D1_BITMAP_PROPERTIES1 {
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                dpiX: 96.0, dpiY: 96.0, ..Default::default()
            };
            let bmp = dc.CreateBitmap(D2D_SIZE_U { width: w, height: h }, Some(bits.as_ptr() as _), w * 4, &props)?;
            let dst = D2D_RECT_F { left: x, top: y, right: x + px, bottom: y + px };
            dc.DrawBitmap(&bmp, Some(&dst), 1.0, D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC, None, None);
            Ok(())
        }
    }

    /// Draw an 18x18 SVG icon with its top-left corner at (x, y), inside a `draw` call.
    pub fn svg(dc: &ID2D1DeviceContext, svg: &str, x: f32, y: f32, px: f32) -> Result<()> {
        unsafe {
            let dc: ID2D1DeviceContext5 = dc.cast()?;
            let stream = SHCreateMemStream(Some(svg.as_bytes())).ok_or(E_FAIL)?;
            let doc = dc.CreateSvgDocument(&stream, D2D_SIZE_F { width: 18.0, height: 18.0 })?;
            let mut base = Matrix3x2::default();
            dc.GetTransform(&mut base);
            let k = px / 18.0;
            dc.SetTransform(&(Matrix3x2 { M11: k, M12: 0.0, M21: 0.0, M22: k, M31: x, M32: y } * base));
            dc.DrawSvgDocument(&doc);
            dc.SetTransform(&base);
            Ok(())
        }
    }

    /// Blurred, tinted panel with rounded corners and a hairline border.
    /// A tint of 170 keeps white text above 5:1 contrast even over a white window.
    pub fn glass(&self, radius: f32, tint_alpha: u8) -> Result<Glass> {
        let root = self.comp.CreateContainerVisual()?;
        let blur = self.comp.CreateSpriteVisual()?;
        blur.SetBrush(&self.comp.CreateHostBackdropBrush()?)?;
        let tint = self.comp.CreateSpriteVisual()?;
        tint.SetBrush(&self.comp.CreateColorBrushWithColor(rgba(28, 28, 34, tint_alpha))?)?;
        let geo = self.comp.CreateRoundedRectangleGeometry()?;
        geo.SetCornerRadius(Vector2 { X: radius, Y: radius })?;
        root.SetClip(&self.comp.CreateGeometricClipWithGeometry(&geo)?)?;
        root.Children()?.InsertAtTop(&blur)?;
        root.Children()?.InsertAtTop(&tint)?;
        let line = self.comp.CreateShapeVisual()?;
        let edge = self.comp.CreateRoundedRectangleGeometry()?;
        edge.SetCornerRadius(Vector2 { X: (radius - 0.5).max(0.0), Y: (radius - 0.5).max(0.0) })?;
        edge.SetOffset(Vector2 { X: 0.5, Y: 0.5 })?;
        let shape = self.comp.CreateSpriteShapeWithGeometry(&edge)?;
        shape.SetStrokeBrush(&self.comp.CreateColorBrushWithColor(rgba(255, 255, 255, 46))?)?;
        shape.SetStrokeThickness(1.0)?;
        line.Shapes()?.Append(&shape)?;
        if radius > 0.0 {
            root.Children()?.InsertAtTop(&line)?;
        }
        Ok(Glass { root, blur, tint, line, geo, edge })
    }
}

pub struct Glass {
    pub root: ContainerVisual,
    blur: SpriteVisual,
    tint: SpriteVisual,
    line: ShapeVisual,
    geo: CompositionRoundedRectangleGeometry,
    edge: CompositionRoundedRectangleGeometry,
}

impl Glass {
    pub fn resize(&self, w: f32, h: f32) -> Result<()> {
        let size = Vector2 { X: w, Y: h };
        self.root.SetSize(size)?;
        self.blur.SetSize(size)?;
        self.tint.SetSize(size)?;
        self.line.SetSize(size)?;
        self.geo.SetSize(size)?;
        self.edge.SetSize(Vector2 { X: w - 1.0, Y: h - 1.0 })
    }
}

/// 256px premultiplied BGRA icon for a file, shortcut or shell:AppsFolder item.
pub fn icon_pixels(path: &str) -> Result<(u32, u32, Vec<u8>)> {
    unsafe {
        let item: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(path), None)?;
        let bmp = item.GetImage(SIZE { cx: 256, cy: 256 }, SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK)?;
        let mut info = BITMAP::default();
        GetObjectW(bmp.into(), size_of::<BITMAP>() as i32, Some(&mut info as *mut _ as _));
        let (w, h) = (info.bmWidth, info.bmHeight.abs());
        let mut bits = vec![0u8; (w * h * 4) as usize];
        let mut bi = BITMAPINFO::default();
        bi.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h,
            biPlanes: 1, biBitCount: 32, ..Default::default() };
        let dc = GetDC(None);
        let rows = GetDIBits(dc, bmp, 0, h as u32, Some(bits.as_mut_ptr() as _), &mut bi, DIB_RGB_COLORS);
        ReleaseDC(None, dc);
        let _ = DeleteObject(bmp.into());
        if rows == 0 { return Err(E_FAIL.into()); }
        Ok((w as u32, h as u32, bits))
    }
}
