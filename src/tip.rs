//! Small label under the top bar that names what the cursor rests on.
use crate::gfx::*;
use windows::{UI::Composition::{Desktop::DesktopWindowTarget, SpriteVisual}, Win32::{Foundation::*, Graphics::Direct2D::{Common::*, *}, UI::WindowsAndMessaging::*}, core::*};
use windows_numerics::Vector2;

pub struct Tip { hwnd: HWND, face: SpriteVisual, _target: DesktopWindowTarget }

impl Tip {
    pub fn new(g: &Gfx, hwnd: HWND) -> Result<Tip> {
        let (target, root) = g.attach(hwnd)?;
        let face = g.comp.CreateSpriteVisual()?;
        root.Children()?.InsertAtTop(&face)?;
        Ok(Tip { hwnd, face, _target: target })
    }

    /// Centred on `x`, kept inside the monitor.
    pub fn show(&self, g: &Gfx, text: &str, x: i32, y: i32, screen: RECT) -> Result<()> {
        let lines = text.lines().map(str::trim_end).filter(|l| !l.is_empty()).take(6)
            .map(|l| g.text(l, w!("Segoe UI Variable Text"), 12.0, false, 420.0)).collect::<Result<Vec<_>>>()?;
        let w = lines.iter().fold(0.0f32, |w, l| w.max(l.1)).ceil() + 20.0;
        let h = lines.len() as f32 * 17.0 + 10.0;
        let size = Vector2 { X: w, Y: h };
        self.face.SetBrush(&g.draw(w, h, |dc| unsafe {
            dc.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let back = dc.CreateSolidColorBrush(&D2D1_COLOR_F { r: 0.11, g: 0.11, b: 0.14, a: 0.95 }, None)?;
            let ink = dc.CreateSolidColorBrush(&D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.95 }, None)?;
            dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: 0.0, top: 0.0, right: w, bottom: h }, radiusX: 7.0, radiusY: 7.0 }, &back);
            for (n, (line, _)) in lines.iter().enumerate() {
                dc.DrawTextLayout(Vector2 { X: 10.0, Y: 5.0 + n as f32 * 17.0 }, line, &ink, D2D1_DRAW_TEXT_OPTIONS_NONE);
            }
            Ok(())
        })?)?;
        self.face.SetSize(size)?;
        let left = (x - w as i32 / 2).min(screen.right - w as i32 - 6).max(screen.left + 6);
        unsafe { SetWindowPos(self.hwnd, Some(HWND_TOPMOST), left, y, w as i32, h as i32, SWP_NOACTIVATE | SWP_SHOWWINDOW) }
    }
    pub fn hide(&self) { unsafe { let _ = ShowWindow(self.hwnd, SW_HIDE); } }
}
