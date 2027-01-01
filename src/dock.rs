//! The dock: pinned and running apps, magnification, bounce, labels.
use crate::{fx, gfx::*, layout::*, sys};
use std::{cell::{Cell, RefCell}, time::Instant};
use windows::{UI::Composition::{Desktop::DesktopWindowTarget, *}, Win32::{Foundation::*, Graphics::Direct2D::{Common::*, *}, UI::WindowsAndMessaging::*}, core::*};
use windows_numerics::{Vector2, Vector3};

pub const H: f32 = 170.0;
pub const BAR: f32 = BASE + 22.0;
pub const FLOAT: f32 = 8.0; // gap between the dock and the screen edge
const FOOT: f32 = FLOAT + 13.0; // icon bottoms, from the screen edge
pub const REACH_UP: i32 = (FOOT + MAX + 10.0) as i32; // clear of the largest icon
const LIT: f32 = MAX + 8.0;
const LIMIT: usize = 28; // ponytail: what fits 1920px; shrink icons instead if that is ever hit

/// `wins` holds every open window, front-most first, and whether it is on this virtual desktop.
struct Item { key: String, target: String, name: String, pinned: bool, icon: SpriteVisual, dot: SpriteVisual, wins: Vec<(HWND, bool)>, life: f32, jump: Option<Jump>, alert: bool }

/// A bounce: when it began, and the window count at launch. It goes on until that changes.
#[derive(Clone, Copy)]
struct Jump { from: Instant, waiting: Option<usize> }

pub struct Dock {
    pub hwnd: HWND,
    width: Cell<f32>,
    root: ContainerVisual,
    glass: Glass,
    layer: ContainerVisual,
    label: SpriteVisual,
    /// Highlight behind an icon that would take the dragged files.
    lit: SpriteVisual,
    dot_brush: CompositionSurfaceBrush,
    alert_brush: CompositionSurfaceBrush,
    /// Slide out for a moment because an app wants attention.
    peek: Cell<Option<Instant>>,
    items: RefCell<Vec<Item>>,
    labelled: RefCell<String>,
    cursor: Cell<f32>,
    pub hover: Cell<bool>,
    /// A maximized or full-screen window is in front, so stay out of its way.
    pub covered: Cell<bool>,
    /// The cursor called the dock back from the screen edge.
    pub near: Cell<bool>,
    /// Window previews are open, so leave out the name label.
    pub previewing: Cell<bool>,
    /// Files are being dragged over us.
    pub dragging: Cell<bool>,
    slide: Cell<f32>, // 0 in place, 1 off screen
    t: Cell<f32>,
    _target: DesktopWindowTarget,
}

impl Dock {
    pub fn new(g: &Gfx, hwnd: HWND, width: f32, pins: &[(String, String)]) -> Result<Dock> {
        let (target, root) = g.attach(hwnd)?;
        let glass = g.glass(20.0, 110)?;
        let layer = g.comp.CreateContainerVisual()?;
        let label = g.comp.CreateSpriteVisual()?;
        root.Children()?.InsertAtTop(&glass.root)?;
        let lit = g.comp.CreateSpriteVisual()?;
        lit.SetBrush(&g.draw(LIT, LIT, |dc| unsafe {
            let ink = dc.CreateSolidColorBrush(&D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.38 }, None)?;
            dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: 0.0, top: 0.0, right: LIT, bottom: LIT }, radiusX: 18.0, radiusY: 18.0 }, &ink);
            Ok(())
        })?)?;
        lit.SetOpacity(0.0)?;
        root.Children()?.InsertAtTop(&lit)?;
        root.Children()?.InsertAtTop(&layer)?;
        root.Children()?.InsertAtTop(&label)?;
        let dot = |r: f32, green: f32, b: f32| g.draw(4.0, 4.0, |dc| unsafe {
            let ink = dc.CreateSolidColorBrush(&D2D1_COLOR_F { r, g: green, b, a: 0.95 }, None)?;
            dc.FillEllipse(&D2D1_ELLIPSE { point: Vector2 { X: 2.0, Y: 2.0 }, radiusX: 2.0, radiusY: 2.0 }, &ink);
            Ok(())
        });
        let (dot_brush, alert_brush) = (dot(1.0, 1.0, 1.0)?, dot(1.0, 0.58, 0.0)?);
        let d = Dock { hwnd, width: Cell::new(width), root, glass, layer, label, lit, dot_brush, alert_brush, peek: Cell::new(None), items: Default::default(), labelled: Default::default(),
            cursor: Cell::new(0.0), hover: Cell::new(false), covered: Cell::new(false), near: Cell::new(false), previewing: Cell::new(false), dragging: Cell::new(false), slide: Cell::new(0.0), t: Cell::new(0.0), _target: target };
        for (target, key) in pins {
            match d.item(g, target, key, true) {
                Ok(i) => d.items.borrow_mut().push(Item { life: 1.0, ..i }),
                Err(e) => eprintln!("skipping pin {target}: {e}"), // e.g. uninstalled
            }
        }
        Ok(d)
    }

    fn item(&self, g: &Gfx, target: &str, key: &str, pinned: bool) -> Result<Item> {
        let brush = g.icon(target, 128.0)?;
        let (icon, dot) = (g.comp.CreateSpriteVisual()?, g.comp.CreateSpriteVisual()?);
        icon.SetBrush(&brush)?;
        dot.SetBrush(&self.dot_brush)?;
        dot.SetSize(Vector2 { X: 4.0, Y: 4.0 })?;
        self.layer.Children()?.InsertAtTop(&icon)?;
        self.layer.Children()?.InsertAtTop(&dot)?;
        Ok(Item { key: key.into(), target: target.into(), name: sys::app_name(target), pinned, icon, dot, wins: vec![], life: 0.0, jump: None, alert: false })
    }

    /// Match open windows to icons, adding unpinned running apps.
    pub fn refresh(&self, g: &Gfx, wins: &[sys::Win]) -> Result<()> {
        // Icon and name lookups can run other messages, so do them before borrowing the list.
        let (mut new, count): (Vec<Item>, usize) = (vec![], self.items.borrow().len());
        for w in wins {
            let known = self.items.borrow().iter().any(|i| i.key == w.key) || new.iter().any(|i| i.key == w.key);
            if known || count + new.len() >= LIMIT { continue; }
            let item = self.item(g, &w.target, &w.key, false)
                .or_else(|_| self.item(g, "C:\\Windows\\System32\\cmd.exe", &w.key, false)); // icon unreadable: generic one
            if let Ok(mut i) = item { i.target = w.target.clone(); i.name = sys::app_name(&w.target); new.push(i); }
        }
        let mut items = self.items.borrow_mut();
        items.append(&mut new);
        for i in items.iter_mut() {
            i.wins = wins.iter().filter(|w| w.key == i.key).map(|w| (w.hwnd, w.here)).collect();
        }
        drop(items);
        self.place(g)
    }

    fn left(&self, life: &[f32]) -> f32 { ((self.width.get() - bar_width(life)) / 2.0).round() }

    /// Move to another monitor, sliding up from its bottom edge.
    pub fn move_to(&self, g: &Gfx, screen: RECT) -> Result<()> {
        let w = screen.right - screen.left;
        self.width.set(w as f32);
        self.slide.set(0.99); // nearly off screen, so the animation runs
        self.root.SetOffset(Vector3 { X: 0.0, Y: FLOAT + MAX + 14.0, Z: 0.0 })?;
        unsafe { SetWindowPos(self.hwnd, Some(HWND_TOPMOST), screen.left, screen.bottom - H as i32, w, H as i32, SWP_NOACTIVATE)?; }
        self.place(g)?;
        self.clickable();
        Ok(())
    }

    fn slide_goal(&self) -> f32 {
        let peeking = self.peek.get().is_some_and(|p| p.elapsed().as_secs() < 3);
        if self.covered.get() && !self.near.get() && !peeking { 1.0 } else { 0.0 }
    }

    /// An app flashed its window: bounce, mark its dot, and show ourselves unless that would cover a video or game.
    pub fn alert(&self, g: &Gfx, h: HWND, show: bool) -> Result<()> {
        if let Some(i) = self.items.borrow_mut().iter_mut().find(|i| i.wins.iter().any(|w| w.0 == h)) {
            if i.alert { return Ok(()); } // flashing repeats; once is enough
            i.alert = true;
            i.jump = Some(Jump { from: Instant::now(), waiting: None });
            i.dot.SetBrush(&self.alert_brush)?;
            if show { self.peek.set(Some(Instant::now())); }
        }
        self.place(g)
    }
    /// The user is looking at this window now.
    pub fn seen(&self, h: HWND) {
        if let Some(i) = self.items.borrow_mut().iter_mut().find(|i| i.alert && i.wins.iter().any(|w| w.0 == h)) {
            i.alert = false;
            let _ = i.dot.SetBrush(&self.dot_brush);
        }
    }

    /// Is the icon under the cursor pinned, and can it move left or right?
    pub fn pin_state(&self) -> Option<(bool, bool, bool)> {
        let n = self.under()?;
        let items = self.items.borrow();
        let pins = items.iter().filter(|i| i.pinned).count();
        Some((items[n].pinned, items[n].pinned && n > 0, items[n].pinned && n + 1 < pins))
    }
    /// Pin or unpin (0), or move by one place (-1 or 1). Returns the new pin list to save.
    pub fn repin(&self, g: &Gfx, step: isize) -> Result<Vec<(String, String)>> {
        if let Some(n) = self.under() {
            let mut items = self.items.borrow_mut();
            let pins = items.iter().filter(|i| i.pinned).count();
            if step != 0 {
                let to = n as isize + step;
                if items[n].pinned && to >= 0 && (to as usize) < pins { items.swap(n, to as usize); }
            } else {
                let mut i = items.remove(n);
                i.pinned = !i.pinned;
                let at = if i.pinned { i.target = sys::pin_target(&i.target, i.wins.first().map(|w| w.0)); pins } else { pins - 1 };
                items.insert(at, i); // pinned apps come first
            }
        }
        self.place(g)?;
        Ok(self.items.borrow().iter().filter(|i| i.pinned).map(|i| (i.target.clone(), i.key.clone())).collect())
    }
    pub fn under(&self) -> Option<usize> {
        let life: Vec<f32> = self.items.borrow().iter().map(|i| i.life).collect();
        self.hit(&magnify(&life, self.cursor.get(), self.t.get()).0)
    }

    /// Should the dock be out, given the cursor height? Touching the edge calls it; leaving its band dismisses it.
    pub fn called(&self, y: f32, over: bool) -> bool {
        self.covered.get() && (y >= H - 2.0 || (self.near.get() && (over || y >= H - FLOAT - BAR - 10.0)))
    }

    /// Cursor position in window coordinates. Returns true while it is over the dock.
    pub fn point(&self, x: f32, y: f32) -> bool {
        let life: Vec<f32> = self.items.borrow().iter().map(|i| i.life).collect();
        let left = self.left(&life);
        let (pos, l, r) = magnify(&life, self.cursor.get(), self.t.get());
        let on_bar = x >= left + l && x < left + r && y >= H - FLOAT - BAR;
        let on_icon = pos.iter().any(|p| x >= left + p.0 && x < left + p.0 + p.1 && y >= H - FOOT - p.1);
        let over = self.slide_goal() == 0.0 && (on_bar || on_icon);
        if over { self.cursor.set(x - left); }
        over
    }

    /// Only the dock itself takes clicks; the rest of the strip belongs to the windows behind it.
    pub fn clickable(&self) {
        if self.slide.get() == 1.0 { // tucked away: just a sliver at the edge to call it back
            return sys::region(self.hwnd, RECT { left: 0, top: H as i32 - 1, right: self.width.get() as i32, bottom: H as i32 });
        }
        let life: Vec<f32> = self.items.borrow().iter().map(|i| i.life).collect();
        let (w, left) = (bar_width(&life), self.left(&life));
        let grow = if self.hover.get() || self.t.get() > 0.0 { 120.0 } else { 0.0 };
        let top = if grow > 0.0 { 0.0 } else { H - FLOAT - BAR };
        // Runs down to the screen edge so overshooting still hits the dock.
        sys::region(self.hwnd, RECT { left: (left - grow) as i32, top: top as i32, right: (left + w + grow) as i32, bottom: H as i32 });
    }

    /// Advance animations. Returns false once everything has settled.
    pub fn step(&self, g: &Gfx, dt: f32) -> Result<bool> {
        let goal = if self.hover.get() { 1.0 } else { 0.0 };
        let ease = |v: f32, goal: f32, rate: f32| { let n = v + (goal - v) * (1.0 - (-dt * rate).exp()); if (goal - n).abs() < 0.004 { goal } else { n } };
        let mut moving = self.t.get() != goal;
        self.t.set(ease(self.t.get(), goal, 18.0));
        let mut resized = false;
        let goal = self.slide_goal();
        if self.slide.get() != goal {
            self.slide.set(ease(self.slide.get(), goal, 14.0));
            self.root.SetOffset(Vector3 { X: 0.0, Y: self.slide.get() * (FLOAT + MAX + 14.0), Z: 0.0 })?;
            moving = true;
            resized = true;
        }
        {
            let mut items = self.items.borrow_mut();
            for i in items.iter_mut() {
                let goal = if i.pinned || !i.wins.is_empty() { 1.0 } else { 0.0 };
                if i.life != goal { i.life = ease(i.life, goal, 12.0); moving = true; resized = true; }
                if let Some(j) = i.jump {
                    moving = true;
                    let s = j.from.elapsed().as_secs_f32();
                    let done = s > 10.0 || (s > 1.4 && j.waiting.is_none_or(|n| i.wins.len() != n));
                    if done && bounce(s) < 3.0 { i.jump = None; } // finish on the ground
                }
            }
            let kids = self.layer.Children()?;
            items.retain(|i| {
                let keep = i.life > 0.0 || i.pinned || !i.wins.is_empty();
                if !keep { let _ = kids.Remove(&i.icon); let _ = kids.Remove(&i.dot); }
                keep
            });
        }
        if moving { self.place(g)?; }
        if resized || (moving && self.t.get() == 0.0) { self.clickable(); }
        Ok(moving)
    }

    pub fn busy(&self) -> bool {
        let goal = if self.hover.get() { 1.0 } else { 0.0 };
        self.t.get() != goal || self.slide.get() != self.slide_goal() || self.items.borrow().iter().any(|i| i.jump.is_some() || i.life != if i.pinned || !i.wins.is_empty() { 1.0 } else { 0.0 })
    }

    pub fn place(&self, g: &Gfx) -> Result<()> {
        let items = self.items.borrow();
        let life: Vec<f32> = items.iter().map(|i| i.life).collect();
        let left = self.left(&life);
        let (pos, l, r) = magnify(&life, self.cursor.get(), self.t.get());
        self.glass.resize((r - l).max(1.0), BAR)?;
        self.glass.root.SetOffset(Vector3 { X: left + l, Y: H - FLOAT - BAR, Z: 0.0 })?;
        for (i, (x, s)) in items.iter().zip(&pos) {
            let up = i.jump.map_or(0.0, |j| bounce(j.from.elapsed().as_secs_f32()));
            i.icon.SetSize(Vector2 { X: *s, Y: *s })?;
            i.icon.SetOffset(Vector3 { X: left + x, Y: H - FOOT - s - up, Z: 0.0 })?;
            i.dot.SetOffset(Vector3 { X: left + x + s / 2.0 - 2.0, Y: H - FLOAT - 8.0, Z: 0.0 })?;
            i.dot.SetOpacity(if i.wins.is_empty() { 0.0 } else { i.life })?;
        }
        let mut win = RECT::default();
        unsafe { let _ = GetWindowRect(self.hwnd, &mut win); }
        let (wx, wy) = (win.left as f32, win.top as f32);
        fx::aim(items.iter().zip(&pos).map(|(i, (x, s))| fx::Spot { key: i.key.clone(), wins: i.wins.iter().map(|w| w.0.0 as isize).collect(),
            x: wx + left + x + s / 2.0, y: wy + H - FOOT - s / 2.0, size: *s }).collect(), (wx + self.width.get() / 2.0, wy + H - 2.0));
        let hit = (self.hover.get() && !self.previewing.get()).then(|| self.hit(&pos)).flatten();
        self.label.SetOpacity(if hit.is_some() { self.t.get() } else { 0.0 })?;
        let lit = hit.filter(|n| self.dragging.get() && crate::drop::opener(&items[*n].target, &items[*n].key) != crate::drop::Opener::Nothing);
        self.lit.SetOpacity(if lit.is_some() { self.t.get() } else { 0.0 })?;
        if let Some((x, s)) = lit.map(|n| pos[n]) {
            self.lit.SetSize(Vector2 { X: s + 8.0, Y: s + 8.0 })?;
            self.lit.SetOffset(Vector3 { X: left + x - 4.0, Y: H - FOOT - s - 4.0, Z: 0.0 })?;
        }
        if let Some(n) = hit {
            if *self.labelled.borrow() != items[n].name {
                let (layout, w) = g.text(&items[n].name, w!("Segoe UI Variable Text"), 13.0, false, 260.0)?;
                let size = Vector2 { X: w.ceil() + 22.0, Y: 26.0 };
                self.label.SetBrush(&g.draw(size.X, size.Y, |dc| unsafe {
                    dc.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                    let back = dc.CreateSolidColorBrush(&D2D1_COLOR_F { r: 0.11, g: 0.11, b: 0.14, a: 0.92 }, None)?;
                    let ink = dc.CreateSolidColorBrush(&D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 0.95 }, None)?;
                    dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: D2D_RECT_F { left: 0.0, top: 0.0, right: size.X, bottom: size.Y }, radiusX: 8.0, radiusY: 8.0 }, &back);
                    dc.DrawTextLayout(Vector2 { X: 11.0, Y: 4.0 }, &layout, &ink, D2D1_DRAW_TEXT_OPTIONS_NONE);
                    Ok(())
                })?)?;
                self.label.SetSize(size)?;
                self.labelled.replace(items[n].name.clone());
            }
            let w = self.label.Size()?.X;
            self.label.SetOffset(Vector3 { X: (left + pos[n].0 + (pos[n].1 - w) / 2.0).round(), Y: (H - FOOT - MAX - 38.0).round(), Z: 0.0 })?;
        }
        Ok(())
    }

    /// Icon under the cursor; the gap next to an icon counts as that icon.
    fn hit(&self, pos: &[(f32, f32)]) -> Option<usize> {
        let c = self.cursor.get();
        pos.iter().position(|p| c >= p.0 - GAP / 2.0 && c < p.0 + p.1 + GAP / 2.0)
    }

    /// Returns true when the app is already in front with several windows, so the caller should list them.
    pub fn click(&self, new_window: bool) -> bool {
        let life: Vec<f32> = self.items.borrow().iter().map(|i| i.life).collect();
        let Some(n) = self.hit(&magnify(&life, self.cursor.get(), self.t.get()).0) else { return false };
        let (wins, target) = { let i = &self.items.borrow()[n]; (i.wins.clone(), i.target.clone()) };
        let front = unsafe { GetForegroundWindow() };
        let here: Vec<HWND> = wins.iter().filter(|w| w.1).map(|w| w.0).collect();
        if new_window || wins.is_empty() {
            self.items.borrow_mut()[n].jump = Some(Jump { from: Instant::now(), waiting: Some(wins.len()) });
            fx::opening(&self.items.borrow()[n].key);
            sys::launch(&target);
        } else if here.contains(&front) {
            if wins.len() > 1 { return true; }
            unsafe { let _ = ShowWindowAsync(front, SW_MINIMIZE); }
        } else if let Some(top) = here.iter().position(|h| !unsafe { IsIconic(*h) }.as_bool()) {
            sys::raise_all(&here[top..]);
        } else {
            sys::focus(*here.first().unwrap_or(&wins[0].0)); // minimized, or on another desktop: Windows switches there
        }
        false
    }

    /// Every app in the dock with its windows, for the switcher. The icon pictures are shared, not copied.
    pub fn apps(&self) -> Vec<crate::switcher::Entry> {
        self.items.borrow().iter().map(|i| crate::switcher::Entry { name: i.name.clone(), target: i.target.clone(), icon: i.icon.Brush().ok(), wins: i.wins.clone() }).collect()
    }
    /// Key, target and windows of the icon under the cursor.
    pub fn app(&self) -> Option<(String, String, Vec<(HWND, bool)>)> {
        let n = self.under()?;
        self.items.borrow().get(n).map(|i| (i.key.clone(), i.target.clone(), i.wins.clone()))
    }
    /// The app was given files: bounce until its window opens, or once if it has one already.
    pub fn bounce(&self, key: &str) {
        if let Some(i) = self.items.borrow_mut().iter_mut().find(|i| i.key == key) {
            i.jump = Some(Jump { from: Instant::now(), waiting: i.wins.is_empty().then_some(0) });
        }
    }

    /// Screen position just above the icon under the cursor.
    pub fn above_icon(&self) -> Option<POINT> {
        let life: Vec<f32> = self.items.borrow().iter().map(|i| i.life).collect();
        let (pos, ..) = magnify(&life, self.cursor.get(), self.t.get());
        let (x, size) = pos[self.hit(&pos)?];
        let mut r = RECT::default();
        unsafe { GetWindowRect(self.hwnd, &mut r).ok()?; }
        Some(POINT { x: r.left + (self.left(&life) + x + size / 2.0) as i32, y: r.bottom - (FOOT + size + 10.0) as i32 })
    }

    /// Name and windows of the icon under the cursor, for the right-click menu.
    pub fn target(&self) -> Option<(String, Vec<(HWND, bool)>)> {
        let items = self.items.borrow();
        let life: Vec<f32> = items.iter().map(|i| i.life).collect();
        self.hit(&magnify(&life, self.cursor.get(), self.t.get()).0).map(|n| (items[n].name.clone(), items[n].wins.clone()))
    }
}
