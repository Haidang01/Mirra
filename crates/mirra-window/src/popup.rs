//! Small cards that tell something at a place of the user's choice.
//!
//! Windows shows its own notifications in one corner only. These cards take no focus, wait while
//! the pointer is on them, and go away by themselves. They have a thread of their own.

use mirra_core::config::NotificationPlace;
use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::{mpsc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tracing::warn;
use windows::core::{w, Result, HSTRING};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, GetMonitorInfoW,
    MonitorFromPoint, SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER,
    BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, MONITORINFO, MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    GetDpiForMonitor, SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::WindowsAndMessaging::*;

/// Sizes are in units of 1/96 inch, as in all of Windows.
const WIDTH: f32 = 364.0;
const PADDING: f32 = 14.0;
const ICON: f32 = 40.0;
const ICON_GAP: f32 = 12.0;
const CORNER: f32 = 14.0;
const CLOSE: f32 = 22.0;
/// Room around the card for its shadow.
const SHADOW: f32 = 12.0;
/// Between a card and the edge of the screen, or the next card.
const GAP: f32 = 12.0;
const TITLE_SIZE: f32 = 14.0;
const TEXT_SIZE: f32 = 13.0;
const TEXT_LINES: f32 = 4.0;
const MOST_CARDS: usize = 3;
const FADE: Duration = Duration::from_millis(160);
const TICK_MS: u32 = 15;

const NEWS: u32 = WM_APP + 1;

/// What a card says and does.
pub struct Popup {
    /// A new card takes the place of the one with the same key.
    pub key: String,
    pub title: String,
    pub text: String,
    /// Blurs the text, and the title from this byte on, until the pointer is on the card.
    pub blurred_from: Option<usize>,
    /// A square PNG file.
    pub icon: Option<PathBuf>,
    pub is_dark: bool,
    pub on_click: Box<dyn FnOnce() + Send>,
}

enum News {
    Show(Popup, NotificationPlace),
    Remove(String),
}

struct Desk {
    news: Mutex<mpsc::Sender<News>>,
    window: isize,
}

pub fn show(popup: Popup, place: NotificationPlace) {
    tell(News::Show(popup, place));
}

/// Takes a card back, if it is still there.
pub fn remove(key: &str) {
    tell(News::Remove(key.into()));
}

fn tell(news: News) {
    static DESK: OnceLock<Option<Desk>> = OnceLock::new();
    let is_removal = matches!(news, News::Remove(_));
    // Without a thread there is no card to remove either.
    if is_removal && DESK.get().is_none() {
        return;
    }
    let desk = DESK.get_or_init(|| start().inspect_err(|e| warn!("no popups: {e}")).ok());
    let Some(desk) = desk else { return };
    let is_sent = desk.news.lock().is_ok_and(|to| to.send(news).is_ok());
    if is_sent {
        // SAFETY: Windows checks the handle.
        let _ = unsafe { PostMessageW(HWND(desk.window as *mut _), NEWS, WPARAM(0), LPARAM(0)) };
    }
}

fn start() -> std::io::Result<Desk> {
    let (sender, inbox) = mpsc::channel();
    let (ready, started) = mpsc::channel();
    std::thread::Builder::new()
        .name("mirra-popups".into())
        .spawn(move || run(inbox, &ready))?;
    let window = started
        .recv()
        .map_err(std::io::Error::other)?
        .map_err(std::io::Error::other)?;
    Ok(Desk {
        news: Mutex::new(sender),
        window,
    })
}

thread_local! {
    static CARDS: RefCell<Option<Cards>> = const { RefCell::new(None) };
}

fn run(inbox: mpsc::Receiver<News>, ready: &mpsc::Sender<Result<isize>>) {
    // SAFETY: only concerns the windows of this thread.
    unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    let window = Cards::new(inbox).map(|cards| {
        let window = cards.desk.0 as isize;
        CARDS.set(Some(cards));
        window
    });
    let is_ready = window.is_ok();
    let _ = ready.send(window);
    if !is_ready {
        return;
    }
    let mut message = MSG::default();
    // SAFETY: a plain message loop for the windows of this thread.
    unsafe {
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            DispatchMessageW(&message);
        }
    }
}

struct Cards {
    inbox: mpsc::Receiver<News>,
    painter: Painter,
    /// Never shown. Gets the news and the ticks.
    desk: HWND,
    /// The newest is the last.
    shown: Vec<Card>,
}

struct Card {
    window: HWND,
    popup: Popup,
    place: NotificationPlace,
    face: Face,
    scale: f32,
    is_hovered: bool,
    /// Where the pointer was when the card came, until it moves. A card that comes up under a
    /// resting pointer must neither wait for it nor show what is blurred.
    resting: Option<POINT>,
    /// Distance from the edge of the screen, in pixels. Moves towards where it belongs.
    offset: f32,
    opacity: f32,
    leaves_at: Instant,
    drawn: Option<(i32, i32, u8)>,
}

impl Drop for Card {
    fn drop(&mut self) {
        // SAFETY: the window belongs to this thread and to nobody else.
        let _ = unsafe { DestroyWindow(self.window) };
    }
}

impl Cards {
    fn new(inbox: mpsc::Receiver<News>) -> Result<Self> {
        let painter = Painter::new()?;
        // SAFETY: plain Win32 calls with constant strings.
        let desk = unsafe {
            let class = WNDCLASSW {
                lpfnWndProc: Some(on_message),
                hInstance: GetModuleHandleW(None)?.into(),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                lpszClassName: w!("MirraPopup"),
                ..Default::default()
            };
            RegisterClassW(&class);
            new_window(WINDOW_EX_STYLE(0))?
        };
        Ok(Self {
            inbox,
            painter,
            desk,
            shown: Vec::new(),
        })
    }

    fn read_news(&mut self) {
        while let Ok(news) = self.inbox.try_recv() {
            match news {
                News::Show(popup, place) => {
                    self.shown.retain(|card| card.popup.key != popup.key);
                    if let Err(e) = self.add(popup, place) {
                        warn!("no popup: {e}");
                    }
                }
                News::Remove(key) => {
                    for card in self.shown.iter_mut().filter(|card| card.popup.key == key) {
                        card.leaves_at = Instant::now();
                    }
                }
            }
        }
        self.tick();
    }

    fn add(&mut self, popup: Popup, place: NotificationPlace) -> Result<()> {
        let (_, scale) = primary_screen()?;
        let face = self.painter.paint(&popup, scale, false)?;
        let style = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        // SAFETY: the class was registered by `new`.
        let window = unsafe { new_window(style)? };
        let is_same_place = |card: &&Card| card.place == place;
        if self.shown.iter().filter(is_same_place).count() >= MOST_CARDS {
            if let Some(oldest) = self.shown.iter().position(|card| card.place == place) {
                self.shown.remove(oldest);
            }
        }
        self.shown.push(Card {
            window,
            popup,
            place,
            face,
            scale,
            is_hovered: false,
            resting: pointer(),
            offset: 0.0,
            opacity: 0.0,
            leaves_at: Instant::now() + reading_time(),
            drawn: None,
        });
        // SAFETY: the timer ends with `KillTimer` or with the window.
        unsafe { SetTimer(self.desk, 1, TICK_MS, None) };
        Ok(())
    }

    /// Moves every card a little and shows what changed.
    fn tick(&mut self) {
        let now = Instant::now();
        let pointer = pointer();
        for card in &mut self.shown {
            if card.resting != pointer {
                card.resting = None;
            }
            let is_hovered = card.resting.is_none()
                && pointer.zip(card.drawn).is_some_and(|(at, (left, top, _))| {
                    card.part_at(at.x - left, at.y - top) != Part::Outside
                });
            if is_hovered != card.is_hovered {
                card.is_hovered = is_hovered;
                match self.painter.paint(&card.popup, card.scale, is_hovered) {
                    Ok(face) => card.face = face,
                    Err(e) => warn!("popup not painted: {e}"),
                }
                card.drawn = None;
                // Time to finish reading after the pointer left.
                card.leaves_at = card.leaves_at.max(now + reading_time() / 2);
            }
            let step = TICK_MS as f32 / FADE.as_millis() as f32;
            let is_leaving = !card.is_hovered && now >= card.leaves_at;
            card.opacity = if is_leaving {
                card.opacity - step
            } else {
                (card.opacity + step).min(1.0)
            };
        }
        self.shown.retain(|card| card.opacity > 0.0);
        if self.shown.is_empty() {
            // SAFETY: the timer of `add`.
            let _ = unsafe { KillTimer(self.desk, 1) };
            return;
        }
        let Ok((screen, _)) = primary_screen() else {
            return;
        };
        let mut used: Vec<(NotificationPlace, f32)> = Vec::new();
        // The newest is the closest to the edge.
        for card in self.shown.iter_mut().rev() {
            let place = card.place;
            let found = used.iter().position(|(other, _)| *other == place);
            let slot = found.unwrap_or_else(|| {
                used.push((place, 0.0));
                used.len() - 1
            });
            let target = used[slot].1;
            used[slot].1 += card.face.height as f32 + (GAP - 2.0 * SHADOW) * card.scale;
            let way = target - card.offset;
            card.offset = if way.abs() < 1.0 || card.drawn.is_none() && card.opacity < 0.2 {
                target
            } else {
                card.offset + way * 0.3
            };
            if let Err(e) = card.place_on(&screen) {
                warn!("popup not shown: {e}");
            }
        }
    }

    /// Ends the card. Returns what to do if it was clicked, and not closed.
    fn clicked(&mut self, window: HWND, x: i32, y: i32) -> Option<Box<dyn FnOnce() + Send>> {
        let card = self.shown.iter().position(|card| card.window == window)?;
        match self.shown[card].part_at(x, y) {
            Part::Outside => None,
            Part::Close => {
                self.shown.remove(card);
                None
            }
            Part::Text => {
                let mut card = self.shown.remove(card);
                Some(std::mem::replace(&mut card.popup.on_click, Box::new(|| {})))
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Part {
    Outside,
    Text,
    Close,
}

impl Card {
    /// `x` and `y` are pixels from the upper left corner of the window.
    fn part_at(&self, x: i32, y: i32) -> Part {
        let (x, y) = (x as f32 / self.scale, y as f32 / self.scale);
        let right = self.face.width as f32 / self.scale - SHADOW;
        let bottom = self.face.height as f32 / self.scale - SHADOW;
        if x < SHADOW || y < SHADOW || x >= right || y >= bottom {
            Part::Outside
        } else if x >= right - CLOSE - 8.0 && y < SHADOW + CLOSE + 8.0 {
            Part::Close
        } else {
            Part::Text
        }
    }

    fn place_on(&mut self, screen: &RECT) -> Result<()> {
        let size = (self.face.width, self.face.height);
        // The shadow may reach into the gap.
        let edge = ((GAP - SHADOW) * self.scale) as i32;
        let (x, y) = position(self.place, size, screen, edge, self.offset.round() as i32);
        let alpha = (self.opacity.clamp(0.0, 1.0) * 255.0) as u8;
        if self.drawn == Some((x, y, alpha)) {
            return Ok(());
        }
        let is_first = self.drawn.is_none();
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: alpha,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let size = SIZE {
            cx: size.0,
            cy: size.1,
        };
        // SAFETY: all pointers outlive the call; `face` keeps the picture alive.
        unsafe {
            UpdateLayeredWindow(
                self.window,
                None,
                Some(&POINT { x, y }),
                Some(&size),
                self.face.dc,
                Some(&POINT::default()),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )?;
            if is_first {
                let _ = ShowWindow(self.window, SW_SHOWNOACTIVATE);
            }
        }
        self.drawn = Some((x, y, alpha));
        Ok(())
    }
}

/// Upper left corner of a card of `size`, `offset` away from its edge of the screen.
fn position(
    place: NotificationPlace,
    size: (i32, i32),
    screen: &RECT,
    edge: i32,
    offset: i32,
) -> (i32, i32) {
    use NotificationPlace::*;
    let x = match place {
        TopLeft | BottomLeft => screen.left + edge,
        TopCenter | BottomCenter => (screen.left + screen.right - size.0) / 2,
        TopRight | BottomRight => screen.right - size.0 - edge,
    };
    let y = match place {
        TopLeft | TopCenter | TopRight => screen.top + edge + offset,
        BottomLeft | BottomCenter | BottomRight => screen.bottom - size.1 - edge - offset,
    };
    (x, y)
}

/// The part of the main screen that the taskbar leaves free, and its scale.
fn primary_screen() -> Result<(RECT, f32)> {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let (mut dpi, mut same) = (96, 96);
    // SAFETY: the pointers outlive the calls.
    unsafe {
        let monitor = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
        GetMonitorInfoW(monitor, &mut info).ok()?;
        GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut same)?;
    }
    Ok((info.rcWork, dpi as f32 / 96.0))
}

/// How long the user wants to see notifications, as set in Windows.
fn reading_time() -> Duration {
    let mut seconds = 5u32;
    // SAFETY: Windows writes one number.
    let _ = unsafe {
        SystemParametersInfoW(
            SPI_GETMESSAGEDURATION,
            0,
            Some((&raw mut seconds).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    Duration::from_secs(u64::from(seconds.clamp(3, 300)))
}

fn pointer() -> Option<POINT> {
    let mut at = POINT::default();
    // SAFETY: `at` outlives the call.
    unsafe { GetCursorPos(&mut at) }.ok().map(|()| at)
}

/// # Safety
/// The class has to be registered.
unsafe fn new_window(style: WINDOW_EX_STYLE) -> Result<HWND> {
    // SAFETY: plain Win32 call with constant strings.
    unsafe {
        CreateWindowExW(
            style,
            w!("MirraPopup"),
            w!("Mirra notification"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            GetModuleHandleW(None)?,
            None,
        )
    }
}

unsafe extern "system" fn on_message(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // Closing a card sends messages from within, which must not borrow again.
    let with_cards = |act: &mut dyn FnMut(&mut Cards)| {
        CARDS.with(|cards| {
            if let Ok(mut cards) = cards.try_borrow_mut() {
                if let Some(cards) = cards.as_mut() {
                    act(cards);
                }
            }
        });
    };
    match message {
        NEWS => with_cards(&mut Cards::read_news),
        WM_TIMER => with_cards(&mut Cards::tick),
        WM_LBUTTONUP => {
            let mut on_click = None;
            let x = i32::from(lparam.0 as i16);
            let y = i32::from((lparam.0 >> 16) as i16);
            with_cards(&mut |cards| on_click = cards.clicked(window, x, y));
            if let Some(on_click) = on_click {
                on_click();
            }
        }
        // The user goes on typing where they were.
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        // SAFETY: passes on what Windows gave.
        _ => return unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
    LRESULT(0)
}

/// A painted card.
struct Face {
    dc: HDC,
    bitmap: HBITMAP,
    before: HGDIOBJ,
    width: i32,
    height: i32,
    /// Four bytes each, `width * height` of them, for as long as `bitmap` lives.
    pixels: *mut [u8; 4],
}

impl Face {
    fn new(width: i32, height: i32) -> Result<Self> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                // From the top down.
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = std::ptr::null_mut();
        // SAFETY: `info` is complete; `Drop` frees both.
        unsafe {
            let dc = CreateCompatibleDC(None);
            let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut pixels, None, 0)
                .inspect_err(|_| {
                    let _ = DeleteDC(dc);
                })?;
            let before = SelectObject(dc, bitmap);
            Ok(Self {
                dc,
                bitmap,
                before,
                width,
                height,
                pixels: pixels.cast(),
            })
        }
    }

    fn pixels(&mut self) -> &mut [[u8; 4]] {
        // SAFETY: Windows has finished drawing after `GdiFlush`, and `self` is borrowed.
        unsafe {
            let _ = GdiFlush();
            std::slice::from_raw_parts_mut(self.pixels, (self.width * self.height) as usize)
        }
    }

    /// `area` is left, top, right, bottom in pixels.
    fn blur(&mut self, area: [f32; 4], radius: usize) {
        let (width, height) = (self.width as usize, self.height as usize);
        let [left, top, right, bottom] = area.map(|edge| edge.max(0.0) as usize);
        let (right, bottom) = (right.min(width), bottom.min(height));
        let pixels = self.pixels();
        // Three times is close to a soft lens.
        for _ in 0..3 {
            for y in top..bottom {
                blur_line(
                    pixels,
                    y * width + left,
                    1,
                    right.saturating_sub(left),
                    radius,
                );
            }
            for x in left..right {
                blur_line(
                    pixels,
                    top * width + x,
                    width,
                    bottom.saturating_sub(top),
                    radius,
                );
            }
        }
    }
}

impl Drop for Face {
    fn drop(&mut self) {
        // SAFETY: made by `new` and used nowhere else.
        unsafe {
            SelectObject(self.dc, self.before);
            let _ = DeleteObject(self.bitmap);
            let _ = DeleteDC(self.dc);
        }
    }
}

/// Gives each of `count` pixels, `step` apart, the average of those around it.
fn blur_line(pixels: &mut [[u8; 4]], start: usize, step: usize, count: usize, radius: usize) {
    let line: Vec<[u8; 4]> = (0..count).map(|i| pixels[start + i * step]).collect();
    let around = 2 * radius + 1;
    for i in 0..count {
        let mut sum = [0usize; 4];
        for j in i..i + around {
            let near = line[j.saturating_sub(radius).min(count - 1)];
            for (sum, part) in sum.iter_mut().zip(near) {
                *sum += usize::from(part);
            }
        }
        pixels[start + i * step] = sum.map(|sum| ((sum + radius) / around) as u8);
    }
}

/// Other letters in words of the same length. Blurred letters can be guessed from a picture of
/// the screen, so the real ones are not there at all.
fn stand_in(text: &str) -> String {
    let letters = ['n', 'o', 'a', 'e', 'm', 's', 'u', 'r', 'c', 'v'];
    let mut next = letters.iter().cycle();
    text.chars()
        .map(|c| match c {
            c if c.is_whitespace() => c,
            _ => *next.next().unwrap_or(&'o'),
        })
        .collect()
}

struct Painter {
    target: ID2D1DCRenderTarget,
    writer: IDWriteFactory,
    title: IDWriteTextFormat,
    text: IDWriteTextFormat,
}

fn gray(light: u8, alpha: f32) -> D2D1_COLOR_F {
    rgb([light; 3], alpha)
}

fn rgb([r, g, b]: [u8; 3], alpha: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: f32::from(r) / 255.0,
        g: f32::from(g) / 255.0,
        b: f32::from(b) / 255.0,
        a: alpha,
    }
}

fn rounded(left: f32, top: f32, right: f32, bottom: f32, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT {
        rect: D2D_RECT_F {
            left,
            top,
            right,
            bottom,
        },
        radiusX: radius,
        radiusY: radius,
    }
}

impl Painter {
    fn new() -> Result<Self> {
        let picture = D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        };
        let how = D2D1_RENDER_TARGET_PROPERTIES {
            pixelFormat: picture,
            ..Default::default()
        };
        // SAFETY: plain calls with complete arguments.
        unsafe {
            let factory: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let writer: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let format = |weight, size| -> Result<IDWriteTextFormat> {
                let format = writer.CreateTextFormat(
                    w!("Segoe UI"),
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!("vi-vn"),
                )?;
                let end = DWRITE_TRIMMING {
                    granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                    ..Default::default()
                };
                let dots = writer.CreateEllipsisTrimmingSign(&format)?;
                format.SetTrimming(&end, &dots)?;
                Ok(format)
            };
            let title = format(DWRITE_FONT_WEIGHT_SEMI_BOLD, TITLE_SIZE)?;
            title.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            let text = format(DWRITE_FONT_WEIGHT_NORMAL, TEXT_SIZE)?;
            Ok(Self {
                target: factory.CreateDCRenderTarget(&how)?,
                writer,
                title,
                text,
            })
        }
    }

    fn lay_out(
        &self,
        text: &str,
        format: &IDWriteTextFormat,
        width: f32,
        height: f32,
    ) -> Result<(IDWriteTextLayout, DWRITE_TEXT_METRICS)> {
        let text = HSTRING::from(text);
        let mut size = DWRITE_TEXT_METRICS::default();
        // SAFETY: the text is copied; `size` outlives the call.
        unsafe {
            let layout = self
                .writer
                .CreateTextLayout(text.as_wide(), format, width, height)?;
            layout.GetMetrics(&mut size)?;
            size.height = size.height.min(height);
            Ok((layout, size))
        }
    }

    fn paint(&self, popup: &Popup, scale: f32, is_hovered: bool) -> Result<Face> {
        let left = SHADOW + PADDING;
        let text_left = if popup.icon.is_some() {
            left + ICON + ICON_GAP
        } else {
            left
        };
        let right = SHADOW + WIDTH - PADDING;
        let line = 1.4;
        let blurred_from = popup.blurred_from.filter(|_| !is_hovered);
        // The title leaves room for the cross.
        let title_width = right - text_left - CLOSE;
        let lay_out_title =
            |title: &str, width| self.lay_out(title, &self.title, width, TITLE_SIZE * line);
        let title = popup.title.trim_end();
        // The card keeps its size when the pointer comes, so the real words set it.
        let title_height = lay_out_title(title, title_width)?.1.height;
        let (open, blurred) = title
            .split_at_checked(blurred_from.unwrap_or(title.len()).min(title.len()))
            .unwrap_or(("", title));
        let (open_title, size) = lay_out_title(open, title_width)?;
        let open_width = size.widthIncludingTrailingWhitespace.min(title_width);
        let (blurred_title, _) = lay_out_title(&stand_in(blurred), title_width - open_width)?;
        let text = popup.text.trim();
        let (mut text_layout, size) = self.lay_out(
            text,
            &self.text,
            right - text_left,
            if text.is_empty() {
                0.0
            } else {
                TEXT_SIZE * line * TEXT_LINES
            },
        )?;
        let text_height = size.height;
        if blurred_from.is_some() {
            let room = text_height + 0.5;
            text_layout = self
                .lay_out(&stand_in(text), &self.text, right - text_left, room)?
                .0;
        }
        let gap = if text_height > 0.0 { 2.0 } else { 0.0 };
        let words = title_height + gap + text_height;
        let inside = words.max(if popup.icon.is_some() { ICON } else { 0.0 });
        let height = inside + 2.0 * PADDING;
        let pixels = |length: f32| (length * scale).ceil() as i32;
        let mut face = Face::new(pixels(WIDTH + 2.0 * SHADOW), pixels(height + 2.0 * SHADOW))?;
        let icon = popup.icon.as_ref().and_then(|path| {
            let file = std::fs::read(path).ok()?;
            crate::icon::small_picture(&file, pixels(ICON) as u32).ok()
        });
        let whole = RECT {
            left: 0,
            top: 0,
            right: face.width,
            bottom: face.height,
        };
        let (paper, rim, strong, soft) = if popup.is_dark {
            (
                rgb([38, 41, 51], 1.0),
                gray(255, 0.16),
                gray(255, 1.0),
                rgb([205, 209, 219], 1.0),
            )
        } else {
            (
                rgb([250, 250, 252], 1.0),
                gray(0, 0.12),
                rgb([22, 24, 30], 1.0),
                rgb([72, 77, 90], 1.0),
            )
        };
        // A single line sits in the middle of the icon.
        let text_top = SHADOW + PADDING + ((inside - words) / 2.0).max(0.0);
        let below_title = text_top + title_height;
        // SAFETY: everything drawn lives until `EndDraw`.
        unsafe {
            let target = &self.target;
            target.BindDC(face.dc, &whole)?;
            target.SetDpi(96.0 * scale, 96.0 * scale);
            // Colored edges only look right on a background that does not shine through.
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            target.BeginDraw();
            target.Clear(Some(&gray(0, 0.0)));
            let brush = target.CreateSolidColorBrush(&gray(0, 0.028), None)?;
            let (bottom, end) = (SHADOW + height, SHADOW + WIDTH);
            for i in 0..10 {
                let by = i as f32;
                let layer = rounded(
                    SHADOW - by,
                    SHADOW - by + 2.0,
                    end + by,
                    bottom + by + 2.0,
                    CORNER + by,
                );
                target.FillRoundedRectangle(&layer, &brush);
            }
            let card = rounded(SHADOW, SHADOW, end, bottom, CORNER);
            brush.SetColor(&paper);
            target.FillRoundedRectangle(&card, &brush);
            brush.SetColor(&rim);
            let edge = rounded(
                SHADOW + 0.5,
                SHADOW + 0.5,
                end - 0.5,
                bottom - 0.5,
                CORNER - 0.5,
            );
            target.DrawRoundedRectangle(&edge, &brush, 1.0, None);

            let top = SHADOW + PADDING;
            if let Some(icon) = icon {
                let bitmap = bitmap(target, icon)?;
                let place = D2D_RECT_F {
                    left,
                    top,
                    right: left + ICON,
                    bottom: top + ICON,
                };
                let smooth = D2D1_BITMAP_INTERPOLATION_MODE_LINEAR;
                target.DrawBitmap(&bitmap, Some(&place), 1.0, smooth, None);
            }
            let write = |layout: &IDWriteTextLayout, x, y, color: &D2D1_COLOR_F| {
                brush.SetColor(color);
                let at = D2D_POINT_2F { x, y };
                let how = D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT;
                target.DrawTextLayout(at, layout, &brush, how);
            };
            write(&open_title, text_left, text_top, &strong);
            write(&blurred_title, text_left + open_width, text_top, &strong);
            write(&text_layout, text_left, below_title + gap, &soft);
            if is_hovered {
                brush.SetColor(&soft);
                let (x, y) = (end - 8.0 - CLOSE / 2.0, SHADOW + 8.0 + CLOSE / 2.0);
                let arm = 4.5;
                for turn in [-1.0, 1.0] {
                    target.DrawLine(
                        D2D_POINT_2F {
                            x: x - arm,
                            y: y - arm * turn,
                        },
                        D2D_POINT_2F {
                            x: x + arm,
                            y: y + arm * turn,
                        },
                        &brush,
                        1.4,
                        None,
                    );
                }
            }
            target.EndDraw(None, None)?;
        }
        if blurred_from.is_some() {
            let radius = (2.0 * scale).round() as usize;
            let mut blur = |area: [f32; 4]| face.blur(area.map(|edge| edge * scale), radius);
            // Ends inside the rim of the card.
            let right = right + PADDING / 2.0;
            blur([text_left + open_width, text_top - 2.0, right, below_title]);
            let bottom = below_title + gap + text_height + PADDING / 2.0;
            blur([text_left - ICON_GAP / 2.0, below_title, right, bottom]);
        }
        Ok(face)
    }
}

/// # Safety
/// `target` has to be between `BeginDraw` and `EndDraw`.
unsafe fn bitmap(
    target: &ID2D1DCRenderTarget,
    mut picture: image::RgbaImage,
) -> Result<ID2D1Bitmap> {
    for pixel in picture.pixels_mut() {
        let [r, g, b, a] = pixel.0;
        let dim = |part: u8| (u16::from(part) * u16::from(a) / 255) as u8;
        pixel.0 = [dim(b), dim(g), dim(r), a];
    }
    let size = D2D_SIZE_U {
        width: picture.width(),
        height: picture.height(),
    };
    let how = D2D1_BITMAP_PROPERTIES {
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
    };
    let row = size.width * 4;
    // SAFETY: `picture` has `height` rows of this length; Windows copies them.
    unsafe { target.CreateBitmap(size, Some(picture.as_ptr().cast()), row, &how) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn popup(title: &str, text: &str, icon: Option<PathBuf>, is_dark: bool) -> Popup {
        Popup {
            key: title.into(),
            title: title.into(),
            text: text.into(),
            blurred_from: None,
            icon,
            is_dark,
            on_click: Box::new(|| {}),
        }
    }

    #[test]
    fn every_place_is_inside_the_screen() {
        use NotificationPlace::*;
        let screen = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        let at = |place, offset| position(place, (400, 100), &screen, 10, offset);
        assert_eq!(at(TopLeft, 0), (10, 10));
        assert_eq!(at(TopCenter, 0), (760, 10));
        assert_eq!(at(TopRight, 0), (1510, 10));
        assert_eq!(at(BottomLeft, 0), (10, 930));
        // Earlier cards make room away from the edge.
        assert_eq!(at(TopRight, 110), (1510, 120));
        assert_eq!(at(BottomCenter, 110), (760, 820));
    }

    #[test]
    fn long_texts_do_not_make_the_card_endless() {
        let painter = Painter::new().unwrap();
        let height = |text: &str| {
            let popup = popup("Zalo · Mẹ", text, None, true);
            painter.paint(&popup, 1.0, false).unwrap().height
        };
        let short = height("Ăn cơm chưa?");
        let long = height(&"Con về sớm nhé, cả nhà đợi cơm. ".repeat(40));
        assert!(height("") < short && short < long);
        assert!(long < 180, "{long}");
    }

    #[test]
    fn a_blurred_card_tells_nothing_until_the_pointer_is_on_it() {
        let painter = Painter::new().unwrap();
        let paint = |title: &str, text: &str, from: Option<usize>, is_hovered| {
            let mut popup = popup(title, text, None, true);
            popup.blurred_from = from;
            let mut face = painter.paint(&popup, 1.0, is_hovered).unwrap();
            (face.height, face.pixels().to_vec())
        };
        let app = "Zalo · ".len();
        // Different words of the same lengths look the same, down to the last pixel.
        let covered = paint("Zalo · Mẹ", "Ăn cơm chưa?", Some(app), false);
        assert!(covered == paint("Zalo · Bố", "Đi học nhé!!", Some(app), false));
        // The sender can stay readable.
        let whole = "Zalo · Mẹ".len();
        let only_text = paint("Zalo · Mẹ", "Ăn cơm chưa?", Some(whole), false);
        assert!(only_text != covered);
        assert!(only_text != paint("Zalo · Bố", "Ăn cơm chưa?", Some(whole), false));

        let open = paint("Zalo · Mẹ", "Ăn cơm chưa?", None, true);
        assert!(open != covered && open.0 == covered.0);
        assert!(open == paint("Zalo · Mẹ", "Ăn cơm chưa?", Some(app), true));
    }

    /// Paints sample cards to `target/home-screens`.
    #[test]
    #[ignore = "writes pictures"]
    fn capture_popups() {
        let folder =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/home-screens");
        std::fs::create_dir_all(&folder).unwrap();
        let icon = folder.join("popup-icon.png");
        std::fs::write(&icon, crate::icon::png(192).unwrap()).unwrap();
        let painter = Painter::new().unwrap();
        for is_dark in [true, false] {
            let samples = [
                ("Zalo · Mẹ", "Ăn cơm chưa con? 😊🍚", true, None),
                (
                    "Messenger · Nhóm cà phê cuối tuần có tên rất là dài luôn",
                    &*"Mai 8 giờ mình gặp ở quán cũ nhé, ai đến trễ thì trả tiền cả bàn. "
                        .repeat(6),
                    true,
                    None,
                ),
                ("Đã nhận file từ iPhone", "IMG_0042.HEIC", false, None),
                ("Điện thoại", "", true, None),
                (
                    "Messages · Mẹ",
                    "Ăn cơm chưa con? Tối nay cả nhà về bà ngoại, con nhớ về sớm nhé",
                    true,
                    Some("Messages · Mẹ".len()),
                ),
                (
                    "Messages · Nguyễn Văn An",
                    "Chuyển khoản giúp mình nhé",
                    true,
                    Some("Messages · ".len()),
                ),
            ];
            for (i, (title, text, has_icon, blurred_from)) in samples.into_iter().enumerate() {
                let mut popup = popup(title, text, has_icon.then(|| icon.clone()), is_dark);
                popup.blurred_from = blurred_from;
                let mut face = painter.paint(&popup, 1.5, i == 1).unwrap();
                let (width, height) = (face.width as u32, face.height as u32);
                let mut picture = image::RgbaImage::new(width, height);
                for (to, from) in picture.pixels_mut().zip(face.pixels()) {
                    // On a gray screen.
                    let behind = 150 * u16::from(255 - from[3]) / 255;
                    let mix = |part: u8| (u16::from(part) + behind).min(255) as u8;
                    to.0 = [mix(from[2]), mix(from[1]), mix(from[0]), 255];
                }
                picture
                    .save(folder.join(format!("popup-{i}-{is_dark}.png")))
                    .unwrap();
            }
        }
    }

    /// Shows a card at every place for a moment.
    #[test]
    #[ignore = "shows cards on this PC"]
    fn shows_cards_everywhere() {
        use NotificationPlace::*;
        for place in [
            TopLeft,
            TopCenter,
            TopRight,
            BottomLeft,
            BottomCenter,
            BottomRight,
        ] {
            let title = format!("{place:?}");
            show(
                popup(&title, "Mirra đang thử vị trí thông báo", None, true),
                place,
            );
        }
        std::thread::sleep(Duration::from_secs(2));
        // SAFETY: only counts the windows of the class.
        let count = || unsafe {
            let mut count = 0;
            let mut last = HWND::default();
            while let Ok(next) = FindWindowExW(None, last, w!("MirraPopup"), None) {
                if IsWindowVisible(next).as_bool() {
                    count += 1;
                }
                last = next;
            }
            count
        };
        assert_eq!(count(), 6);
        remove("TopLeft");
        std::thread::sleep(Duration::from_millis(600));
        assert_eq!(count(), 5);

        let (sender, clicks) = mpsc::channel();
        for (key, x_from_right) in [("text", 200), ("cross", 24)] {
            let sender = sender.clone();
            let mut card = popup(key, "Mirra đang thử bấm", None, false);
            card.on_click = Box::new(move || {
                let _ = sender.send(key);
            });
            show(card, TopCenter);
            std::thread::sleep(Duration::from_millis(500));
            // SAFETY: the same message Windows sends for a click. The newest window is the first.
            unsafe {
                let window = FindWindowExW(None, None, w!("MirraPopup"), None).unwrap();
                let mut area = RECT::default();
                GetWindowRect(window, &mut area).unwrap();
                let (_, scale) = primary_screen().unwrap();
                let x = area.right - area.left - (x_from_right as f32 * scale) as i32;
                let y = (24.0 * scale) as i32;
                let at = LPARAM((y << 16 | x) as isize);
                PostMessageW(window, WM_LBUTTONUP, WPARAM(0), at).unwrap();
            }
            std::thread::sleep(Duration::from_millis(300));
        }
        assert_eq!(clicks.try_iter().collect::<Vec<_>>(), ["text"]);
        assert_eq!(count(), 5);
        // Cards wait for a pointer that is on them, so this only counts while it is elsewhere.
        let is_pointer_on_card = || unsafe {
            let mut class = [0u16; 16];
            let length = GetClassNameW(WindowFromPoint(pointer().unwrap()), &mut class);
            String::from_utf16_lossy(&class[..length as usize]) == "MirraPopup"
        };
        let mut free = Duration::ZERO;
        let mut touched = false;
        while count() > 0 && free < reading_time() * 2 {
            std::thread::sleep(Duration::from_millis(100));
            if is_pointer_on_card() {
                touched = true;
                free = Duration::ZERO;
            } else {
                free += Duration::from_millis(100);
            }
        }
        println!("free for {free:?}, pointer was on a card: {touched}");
        assert_eq!(count(), 0);
    }
}
