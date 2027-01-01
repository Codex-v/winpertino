//! Live thumbnails of an app's windows, shown above its dock icon.
use crate::{gfx::*, sys};
use std::cell::{Cell, RefCell};
use windows::{UI::Composition::{Desktop::DesktopWindowTarget, SpriteVisual}, Win32::{Foundation::*, Graphics::{Direct2D::{Common::*, *}, Dwm::*}, UI::WindowsAndMessaging::*}, core::*};
use windows_numerics::Vector2;

const TILE: (f32, f32) = (216.0, 152.0);
const PAD: f32 = 10.0;
const HEAD: f32 = 26.0; // title row
const MOST: usize = 6; // the right-click list has the rest

pub struct Preview {
    pub hwnd: HWND, glass: Glass, face: SpriteVisual, _target: DesktopWindowTarget,
    wins: RefCell<Vec<(HWND, bool)>>, thumbs: RefCell<Vec<isize>>, hot: Cell<Option<(usize, bool)>>,
}

fn tile_x(n: usize) -> f32 { PAD + n as f32 * (TILE.0 + PAD) }

/// Which tile is at this point, and whether it is the close button.
fn hit(x: f32, y: f32, count: usize) -> Option<(usize, bool)> {
    (0..count).find(|n| x >= tile_x(*n) && x < tile_x(*n) + TILE.0 && y >= PAD && y < PAD + TILE.1)
        .map(|n| (n, x >= tile_x(n) + TILE.0 - HEAD && y < PAD + HEAD))
}

/// Largest rectangle with the source's shape that fits the picture area, centred.
fn fit(src: SIZE, x: f32) -> RECT {
    let (w, h) = (TILE.0 - 12.0, TILE.1 - HEAD - 8.0);
    let k = (w / src.cx.max(1) as f32).min(h / src.cy.max(1) as f32);
    let (tw, th) = (src.cx as f32 * k, src.cy as f32 * k);
    let (l, t) = (x + (TILE.0 - tw) / 2.0, PAD + HEAD + (h - th) / 2.0);
    RECT { left: l as i32, top: t as i32, right: (l + tw) as i32, bottom: (t + th) as i32 }
}

impl Preview {
    pub fn new(g: &Gfx, hwnd: HWND) -> Result<Preview> {
        let (target, root) = g.attach_below(hwnd)?;
        let glass = g.glass(16.0, 170)?;
        let face = g.comp.CreateSpriteVisual()?;
        root.Children()?.InsertAtTop(&glass.root)?;
        root.Children()?.InsertAtTop(&face)?;
        Ok(Preview { hwnd, glass, face, _target: target, wins: Default::default(), thumbs: Default::default(), hot: Cell::new(None) })
    }

    pub fn visible(&self) -> bool { unsafe { IsWindowVisible(self.hwnd).as_bool() } }

    pub fn hide(&self) {
        unsafe {
            for t in self.thumbs.take() { let _ = DwmUnregisterThumbnail(t); }
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    /// `at` is the middle of the icon, just above it.
    pub fn show(&self, g: &Gfx, wins: &[(HWND, bool)], at: POINT, screen: RECT) -> Result<()> {
        unsafe { for t in self.thumbs.take() { let _ = DwmUnregisterThumbnail(t); } }
        let wins: Vec<_> = wins.iter().take(MOST).copied().collect();
        if wins.is_empty() { self.hide(); return Ok(()); }
        let (w, h) = (tile_x(wins.len()), TILE.1 + 2.0 * PAD);
        self.hot.set(None);
        self.wins.replace(wins);
        self.glass.resize(w, h)?;
        self.face.SetSize(Vector2 { X: w, Y: h })?;
        self.draw(g)?;
        let left = (at.x - w as i32 / 2).min(screen.right - w as i32 - 6).max(screen.left + 6);
        unsafe { SetWindowPos(self.hwnd, Some(HWND_TOPMOST), left, at.y - h as i32, w as i32, h as i32, SWP_NOACTIVATE | SWP_SHOWWINDOW)?; }
        for (n, (win, here)) in self.wins.borrow().iter().enumerate() {
            if !here { continue; } // Windows keeps no picture of windows on other desktops
            unsafe {
                let Ok(t) = DwmRegisterThumbnail(self.hwnd, *win) else { continue };
                self.thumbs.borrow_mut().push(t);
                let size = DwmQueryThumbnailSourceSize(t).unwrap_or(SIZE { cx: 16, cy: 9 });
                let p = DWM_THUMBNAIL_PROPERTIES { dwFlags: DWM_TNP_RECTDESTINATION | DWM_TNP_VISIBLE, rcDestination: fit(size, tile_x(n)), fVisible: true.into(), ..Default::default() };
                let _ = DwmUpdateThumbnailProperties(t, &p);
            }
        }
        Ok(())
    }

    fn draw(&self, g: &Gfx) -> Result<()> {
        let (wins, hot) = (self.wins.borrow(), self.hot.get());
        let (w, h) = (tile_x(wins.len()), TILE.1 + 2.0 * PAD);
        let ui = w!("Segoe UI Variable Text");
        let brush = g.draw(w, h, |dc| unsafe {
            dc.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let ink = |r: f32, g: f32, b: f32, a: f32| dc.CreateSolidColorBrush(&D2D1_COLOR_F { r, g, b, a }, None);
            let (white, soft, card, lit, red) = (ink(1., 1., 1., 0.96)?, ink(1., 1., 1., 0.78)?, ink(1., 1., 1., 0.08)?, ink(1., 1., 1., 0.22)?, ink(0.9, 0.25, 0.22, 1.)?);
            for (n, (win, here)) in wins.iter().enumerate() {
                let x = tile_x(n);
                let tile = D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: x, top: PAD, right: x + TILE.0, bottom: PAD + TILE.1 }, radiusX: 9.0, radiusY: 9.0 };
                dc.FillRoundedRectangle(&tile, if hot.is_some_and(|h| h.0 == n) { &lit } else { &card });
                let (title, _) = g.text(&sys::text_of(*win), ui, 12.0, false, TILE.0 - HEAD - 12.0)?;
                dc.DrawTextLayout(Vector2 { X: x + 9.0, Y: PAD + 5.0 }, &title, &white, D2D1_DRAW_TEXT_OPTIONS_NONE);
                let middle = Vector2 { X: x + TILE.0 - HEAD / 2.0, Y: PAD + HEAD / 2.0 };
                if hot == Some((n, true)) { dc.FillEllipse(&D2D1_ELLIPSE { point: middle, radiusX: 9.0, radiusY: 9.0 }, &red); }
                for s in [-1.0, 1.0] {
                    dc.DrawLine(Vector2 { X: middle.X - 3.5, Y: middle.Y - 3.5 * s }, Vector2 { X: middle.X + 3.5, Y: middle.Y + 3.5 * s }, &white, 1.4, None);
                }
                if !here {
                    let (t, tw) = g.text("On another desktop", ui, 12.0, false, TILE.0)?;
                    dc.DrawTextLayout(Vector2 { X: (x + (TILE.0 - tw) / 2.0).round(), Y: PAD + 76.0 }, &t, &soft, D2D1_DRAW_TEXT_OPTIONS_NONE);
                }
            }
            Ok(())
        })?;
        self.face.SetBrush(&brush)
    }

    /// Cursor moved over the previews: light up the tile.
    pub fn hover(&self, g: &Gfx, x: f32, y: f32) -> Result<()> {
        let now = hit(x, y, self.wins.borrow().len());
        if self.hot.replace(now) == now { return Ok(()); }
        self.draw(g)
    }

    pub fn click(&self, x: f32, y: f32, middle: bool) {
        let Some((n, close)) = hit(x, y, self.wins.borrow().len()) else { return };
        let win = self.wins.borrow()[n].0;
        self.hide();
        if close || middle { unsafe { let _ = PostMessageW(Some(win), WM_CLOSE, WPARAM(0), LPARAM(0)); } } else { sys::focus(win); }
    }

    /// Is the cursor on the previews, or crossing the gap between them and the dock?
    pub fn holds(&self, p: POINT) -> bool {
        let mut r = RECT::default();
        self.visible() && unsafe { GetWindowRect(self.hwnd, &mut r) }.is_ok()
            && p.x >= r.left - 8 && p.x < r.right + 8 && p.y >= r.top - 8 && p.y < r.bottom + 46
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tiles_and_close_buttons_are_found() {
        assert_eq!(hit(tile_x(1) + 20.0, 80.0, 3), Some((1, false)));
        assert_eq!(hit(tile_x(2) + TILE.0 - 5.0, PAD + 5.0, 3), Some((2, true)));
        assert_eq!([hit(2.0, 80.0, 3), hit(tile_x(3) + 5.0, 80.0, 3)], [None, None]);
    }
    #[test]
    fn pictures_stay_inside_their_tile() {
        for (cx, cy) in [(1920, 1080), (400, 900), (3000, 200), (0, 0)] {
            let r = fit(SIZE { cx, cy }, tile_x(0));
            assert!(r.left as f32 >= PAD && r.right as f32 <= PAD + TILE.0 && r.top as f32 >= PAD + HEAD - 1.0 && r.bottom as f32 <= PAD + TILE.1);
        }
    }

    /// Needs a screen and two open windows named "Raise test A" and "Raise test B":
    /// cargo test --release live_preview -- --ignored
    #[test]
    #[ignore]
    fn live_preview() {
        unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT { unsafe { DefWindowProcW(h, m, w, l) } }
        let pump = |ms: u64| unsafe {
            let (t, mut m) = (std::time::Instant::now(), MSG::default());
            while t.elapsed().as_millis() < ms as u128 {
                while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() { DispatchMessageW(&m); }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        };
        unsafe {
            let g = Gfx::new().unwrap();
            let cls = w!("desktop_custom_preview_test");
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), lpszClassName: cls, ..Default::default() });
            let h = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP, cls, w!("t"), WS_POPUP, 0, 0, 10, 10, None, None, None, None).unwrap();
            let p = Preview::new(&g, h).unwrap();
            let find = |n: PCWSTR| FindWindowW(None, n).unwrap();
            let (a, b) = (find(w!("Raise test A")), find(w!("Raise test B")));
            let screen = *sys::monitors().last().unwrap();
            p.show(&g, &[(a, true), (b, true), (a, false)], POINT { x: screen.left + 960, y: screen.bottom - 200 }, screen).unwrap();
            assert!(p.visible());
            assert_eq!(p.thumbs.borrow().len(), 2);
            p.hover(&g, tile_x(1) + TILE.0 - 5.0, PAD + 5.0).unwrap();
            pump(3000);
            p.click(tile_x(1) + TILE.0 - 5.0, PAD + 5.0, false);
            pump(700);
            assert!(!p.visible() && IsWindow(Some(a)).as_bool() && !IsWindow(Some(b)).as_bool());
        }
    }
}
