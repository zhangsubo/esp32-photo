//! 800x480 e-paper frame renderer (Calendar + Photo modes) using tiny-skia & cosmic-text.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{anyhow, Result};
use chrono::{DateTime, Datelike, NaiveDate, Utc};
use chrono_tz::Tz;
use cosmic_text::{Align, Attrs, Buffer, Color as TextColor, Family, FontSystem, Metrics, Shaping, SwashCache};
use image::imageops::FilterType;
use image::{DynamicImage, Rgb, RgbImage};
use tiny_skia::{Color, FillRule, LineCap, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform};

use crate::db::{CropFocus, DeviceRecord, DeviceTelemetry, EventRecord, TaskRecord};
use crate::events::{lunar_for_solar, summarize_calendar_events};
use crate::palette::{FRAME_HEIGHT, FRAME_WIDTH};
use crate::weather::WeatherView;

const C_BLACK: Color = Color::BLACK;
const C_WHITE: Color = Color::WHITE;

#[inline]
fn c_red() -> Color {
    Color::from_rgba8(255, 0, 0, 255)
}
#[inline]
fn c_blue() -> Color {
    Color::from_rgba8(0, 0, 255, 255)
}
#[inline]
fn c_green() -> Color {
    Color::from_rgba8(0, 184, 0, 255)
}
#[inline]
fn c_yellow() -> Color {
    Color::from_rgba8(255, 220, 0, 255)
}
#[inline]
fn c_line() -> Color {
    Color::from_rgba8(184, 184, 184, 255)
}
#[inline]
fn c_placeholder() -> Color {
    Color::from_rgba8(240, 237, 230, 255)
}

pub struct TextEngine {
    font_system: FontSystem,
    swash_cache: SwashCache,
    family_name: Option<String>,
}

impl TextEngine {
    pub fn load_default() -> Result<Self> {
        let font_path = find_cjk_font()?;
        let mut font_system =
            FontSystem::new_with_fonts([cosmic_text::fontdb::Source::File(font_path)]);
        let family_name = font_system
            .db()
            .faces()
            .next()
            .and_then(|f| f.families.first().map(|(n, _)| n.clone()));
        if let Some(ref name) = family_name {
            font_system.db_mut().set_sans_serif_family(name);
        }
        Ok(Self {
            font_system,
            swash_cache: SwashCache::new(),
            family_name,
        })
    }

    fn measure_width(&mut self, text: &str, size: f32) -> f32 {
        let attrs = match &self.family_name {
            Some(name) => Attrs::new().family(Family::Name(name.as_str())),
            None => Attrs::new().family(Family::SansSerif),
        };
        let mut buffer = Buffer::new(&mut self.font_system, Metrics::new(size, size * 1.2));
        let mut borrowed = buffer.borrow_with(&mut self.font_system);
        borrowed.set_size(Some(800.0), Some(size * 2.0));
        borrowed.set_text(text, attrs, Shaping::Advanced);
        borrowed.shape_until_scroll(true);
        borrowed
            .layout_runs()
            .map(|r| r.line_w)
            .fold(0.0f32, f32::max)
    }

    fn fit_text(&mut self, text: &str, size: f32, max_width: f32) -> String {
        let clean = text.replace('\n', " ");
        if self.measure_width(&clean, size) <= max_width {
            return clean;
        }
        let mut chars: Vec<char> = clean.chars().collect();
        while !chars.is_empty() {
            chars.pop();
            let candidate: String = chars.iter().collect::<String>() + "…";
            if self.measure_width(&candidate, size) <= max_width {
                return candidate;
            }
        }
        "…".into()
    }

    fn draw_text(
        &mut self,
        pixmap: &mut Pixmap,
        x: f32,
        y: f32,
        text: &str,
        size: f32,
        color: [u8; 3],
        max_width: Option<f32>,
        align: Align,
    ) {
        let fitted = match max_width {
            Some(w) => self.fit_text(text, size, w),
            None => text.to_string(),
        };
        let box_w = max_width.unwrap_or(800.0);
        let attrs = match &self.family_name {
            Some(name) => Attrs::new().family(Family::Name(name.as_str())),
            None => Attrs::new().family(Family::SansSerif),
        };
        let mut buffer = Buffer::new(&mut self.font_system, Metrics::new(size, size * 1.25));
        {
            let mut borrowed = buffer.borrow_with(&mut self.font_system);
            borrowed.set_size(Some(box_w), Some(size * 2.2));
            borrowed.set_text(fitted.as_str(), attrs, Shaping::Advanced);
        }
        for line in &mut buffer.lines {
            line.set_align(Some(align));
        }
        buffer.shape_until_scroll(&mut self.font_system, true);

        let pw = pixmap.width() as i32;
        let ph = pixmap.height() as i32;
        let pixels = pixmap.pixels_mut();
        let tc = TextColor::rgb(color[0], color[1], color[2]);
        let ox = x.round() as i32;
        let oy = y.round() as i32;

        buffer.draw(&mut self.font_system, &mut self.swash_cache, tc, |gx, gy, _, _, c| {
            let px = ox + gx;
            let py = oy + gy;
            if px < 0 || py < 0 || px >= pw || py >= ph {
                return;
            }
            let a = c.a() as u32;
            if a == 0 {
                return;
            }
            let idx = py as usize * pw as usize + px as usize;
            let dst = pixels[idx];
            if a >= 255 {
                if let Some(pm) = tiny_skia::PremultipliedColorU8::from_rgba(c.r(), c.g(), c.b(), 255) {
                    pixels[idx] = pm;
                }
            } else {
                let inv = 255 - a;
                let r = ((c.r() as u32 * a + dst.red() as u32 * inv) / 255) as u8;
                let g = ((c.g() as u32 * a + dst.green() as u32 * inv) / 255) as u8;
                let b = ((c.b() as u32 * a + dst.blue() as u32 * inv) / 255) as u8;
                if let Some(pm) = tiny_skia::PremultipliedColorU8::from_rgba(r, g, b, 255) {
                    pixels[idx] = pm;
                }
            }
        });
    }
}

pub struct Renderer {
    text: Mutex<TextEngine>,
}

pub struct RenderInput<'a> {
    pub device: &'a DeviceRecord,
    pub now_utc: DateTime<Utc>,
    pub weather: &'a WeatherView,
    pub photo_path: Option<&'a Path>,
    pub photo_crop: Option<&'a CropFocus>,
    pub tasks: &'a [TaskRecord],
    pub events: &'a [EventRecord],
}

impl Renderer {
    pub fn new() -> Result<Self> {
        Ok(Self {
            text: Mutex::new(TextEngine::load_default()?),
        })
    }

    pub fn render_device_frame(&self, input: &RenderInput<'_>) -> Result<RgbImage> {
        let tz: Tz = input
            .device
            .timezone
            .parse()
            .map_err(|_| anyhow!("invalid device timezone"))?;
        let local_dt = input.now_utc.with_timezone(&tz);
        let today = local_dt.date_naive();

        let mut pixmap = Pixmap::new(FRAME_WIDTH, FRAME_HEIGHT)
            .ok_or_else(|| anyhow!("failed to allocate 800x480 pixmap"))?;
        pixmap.fill(C_WHITE);

        let mut text = self.text.lock().unwrap();
        if input.device.display_mode == "photo" {
            render_photo_fullscreen(
                &mut pixmap,
                &mut text,
                input.photo_path,
                input.photo_crop,
                input.device.telemetry.as_ref(),
                input.device.local_policy.show_battery,
                input.device.sleep_policy.low_battery_pct,
            )?;
        } else {
            render_calendar_mode(&mut pixmap, &mut text, input, today)?;
        }

        Ok(pixmap_to_rgb(&pixmap))
    }
}

pub fn find_cjk_font() -> Result<PathBuf> {
    let env_path = std::env::var("ESP_PHOTO_FONT").ok();
    let candidates = [
        env_path.as_deref(),
        Some("/System/Library/Fonts/STHeiti Medium.ttc"),
        Some("/System/Library/Fonts/STHeiti Light.ttc"),
        Some("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc"),
        Some("/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc"),
        Some("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc"),
        Some("/usr/share/fonts/wenquanyi/wqy-microhei/wqy-microhei.ttc"),
    ];
    for candidate in candidates.into_iter().flatten() {
        let p = Path::new(candidate);
        if p.is_file() {
            return Ok(p.to_path_buf());
        }
    }
    Err(anyhow!(
        "找不到中文字体；请安装 fonts-noto-cjk 或设置环境变量 ESP_PHOTO_FONT"
    ))
}

fn pixmap_to_rgb(pixmap: &Pixmap) -> RgbImage {
    let mut out = RgbImage::new(pixmap.width(), pixmap.height());
    for (dst, src) in out.pixels_mut().zip(pixmap.pixels().iter()) {
        *dst = Rgb([src.red(), src.green(), src.blue()]);
    }
    out
}

fn render_photo_fullscreen(
    pixmap: &mut Pixmap,
    text: &mut TextEngine,
    photo_path: Option<&Path>,
    photo_crop: Option<&CropFocus>,
    telemetry: Option<&DeviceTelemetry>,
    show_battery: bool,
    low_battery_pct: u8,
) -> Result<()> {
    let default_crop = CropFocus::default();
    let crop = photo_crop.unwrap_or(&default_crop);
    if let Some(path) = photo_path {
        if let Ok(img) = image::open(path) {
            let rotated = if img.height() > img.width() {
                img.rotate90()
            } else {
                img
            };
            blit_cover(pixmap, &rotated, 0, 0, FRAME_WIDTH, FRAME_HEIGHT, crop);
        } else {
            draw_photo_placeholder(pixmap, text, 24.0, 24.0, 752.0, 432.0);
        }
    } else {
        draw_photo_placeholder(pixmap, text, 24.0, 24.0, 752.0, 432.0);
    }

    if show_battery {
        if let Some(tel) = telemetry {
            if let Some(pct) = tel.battery_pct {
                if pct <= low_battery_pct && tel.charging != Some(true) {
                    fill_rect(pixmap, 672.0, 440.0, 114.0, 28.0, C_WHITE);
                    stroke_rect(pixmap, 672.0, 440.0, 114.0, 28.0, c_red(), 2.0);
                    draw_battery_icon(pixmap, 680.0, 447.0, pct, false, low_battery_pct);
                    text.draw_text(
                        pixmap,
                        714.0,
                        446.0,
                        &format!("{pct}% 低电"),
                        14.0,
                        [255, 0, 0],
                        Some(68.0),
                        Align::Left,
                    );
                }
            }
        }
    }
    Ok(())
}

fn render_calendar_mode(
    pixmap: &mut Pixmap,
    text: &mut TextEngine,
    input: &RenderInput<'_>,
    today: NaiveDate,
) -> Result<()> {
    let lunar = lunar_for_solar(today);
    let summary = summarize_calendar_events(input.events, today);

    // 1. Header Left: Date + Lunar + Solar term
    let day_str = format!("{:02}", today.day());
    text.draw_text(pixmap, 22.0, 14.0, &day_str, 68.0, [0, 0, 0], None, Align::Left);
    text.draw_text(
        pixmap,
        118.0,
        22.0,
        &format!("{} 年 {} 月", today.year(), today.month()),
        22.0,
        [0, 0, 0],
        None,
        Align::Left,
    );
    let weekday_names = ["一", "二", "三", "四", "五", "六", "日"];
    let wd = weekday_names[today.weekday().num_days_from_monday() as usize];
    text.draw_text(
        pixmap,
        118.0,
        56.0,
        &format!("星期{wd}"),
        20.0,
        [0, 0, 0],
        None,
        Align::Left,
    );
    text.draw_text(
        pixmap,
        196.0,
        59.0,
        &format!("农历{}{}", lunar.month_name, lunar.day_name),
        17.0,
        [0, 0, 0],
        Some(140.0),
        Align::Left,
    );
    if let Some(term) = lunar.solar_term_today {
        fill_rect(pixmap, 118.0, 86.0, 56.0, 20.0, c_red());
        text.draw_text(
            pixmap,
            118.0,
            88.0,
            &term,
            13.0,
            [255, 255, 255],
            Some(56.0),
            Align::Center,
        );
    }

    // 2. Header Middle: Single City Current Weather + Multi-day Forecast
    draw_line(pixmap, 336.0, 18.0, 336.0, 106.0, c_line(), 1.5);
    let wx = 348.0;
    text.draw_text(
        pixmap,
        wx,
        16.0,
        &input.weather.city,
        18.0,
        [0, 0, 0],
        Some(110.0),
        Align::Left,
    );
    if input.weather.available {
        draw_weather_icon(pixmap, wx + 114.0, 14.0, input.weather.current_code, 26.0);
        text.draw_text(
            pixmap,
            wx + 148.0,
            13.0,
            &input.weather.current_temp,
            24.0,
            [0, 0, 0],
            Some(66.0),
            Align::Left,
        );
        let cond_label = if input.weather.stale {
            format!("{}·旧", input.weather.current_condition)
        } else {
            input.weather.current_condition.clone()
        };
        text.draw_text(
            pixmap,
            wx + 216.0,
            19.0,
            &cond_label,
            13.0,
            [0, 0, 0],
            Some(82.0),
            Align::Left,
        );

        let days_to_show = input.weather.daily.len().min(4);
        let col_w = 74.0;
        for (idx, day) in input.weather.daily.iter().take(days_to_show).enumerate() {
            let cx = wx + idx as f32 * col_w;
            text.draw_text(
                pixmap,
                cx,
                48.0,
                &day.weekday_label,
                12.0,
                [0, 0, 0],
                Some(col_w - 4.0),
                Align::Center,
            );
            draw_weather_icon(pixmap, cx + (col_w - 22.0) / 2.0, 65.0, day.weather_code, 18.0);
            text.draw_text(
                pixmap,
                cx,
                88.0,
                &day.temp_range,
                12.0,
                [0, 0, 0],
                Some(col_w - 4.0),
                Align::Center,
            );
        }
    } else {
        text.draw_text(
            pixmap,
            wx,
            52.0,
            "天气暂不可用",
            16.0,
            [0, 0, 0],
            Some(280.0),
            Align::Left,
        );
    }

    // 3. Header Right: Device SHTC3 Indoor Sensor & Battery Status
    draw_line(pixmap, 652.0, 18.0, 652.0, 106.0, c_line(), 1.5);
    let sx = 662.0;
    let tel = input.device.telemetry.as_ref();
    if input.device.local_policy.show_indoor_sensor {
        text.draw_text(pixmap, sx, 16.0, "室内环境", 13.0, [0, 0, 0], Some(114.0), Align::Left);
        let temp_txt = tel
            .and_then(|t| t.indoor_temp_c)
            .map(|t| format!("{t:.1}°"))
            .unwrap_or_else(|| "--°".into());
        let hum_txt = tel
            .and_then(|t| t.indoor_hum_pct)
            .map(|h| format!("{h:.0}%"))
            .unwrap_or_else(|| "--%".into());
        text.draw_text(pixmap, sx, 36.0, &temp_txt, 20.0, [0, 0, 0], Some(66.0), Align::Left);
        text.draw_text(pixmap, sx + 66.0, 40.0, &hum_txt, 16.0, [0, 0, 255], Some(50.0), Align::Left);
    }

    if input.device.local_policy.show_battery {
        let pct = tel.and_then(|t| t.battery_pct);
        let charging = tel.and_then(|t| t.charging).unwrap_or(false);
        let low_thr = input.device.sleep_policy.low_battery_pct;
        if let Some(p) = pct {
            draw_battery_icon(pixmap, sx, 80.0, p, charging, low_thr);
            let label = if charging {
                format!("{p}% 充")
            } else if p <= low_thr {
                format!("{p}% 低")
            } else {
                format!("{p}%")
            };
            let color = if !charging && p <= low_thr {
                [255, 0, 0]
            } else {
                [0, 0, 0]
            };
            text.draw_text(pixmap, sx + 34.0, 79.0, &label, 14.0, color, Some(80.0), Align::Left);
        } else {
            draw_battery_icon(pixmap, sx, 80.0, 100, false, low_thr);
            text.draw_text(pixmap, sx + 34.0, 79.0, "待上报", 13.0, [0, 0, 0], Some(80.0), Align::Left);
        }
    }

    draw_line(pixmap, 24.0, 114.0, 776.0, 114.0, C_BLACK, 2.0);

    // 4. Left Pane: Photo Window + Next Important Date
    let default_crop = CropFocus::default();
    let crop = input.photo_crop.unwrap_or(&default_crop);
    if let Some(path) = input.photo_path {
        if let Ok(img) = image::open(path) {
            blit_cover(pixmap, &img, 24, 128, 432, 252, crop);
        } else {
            draw_photo_placeholder(pixmap, text, 24.0, 128.0, 432.0, 252.0);
        }
    } else {
        draw_photo_placeholder(pixmap, text, 24.0, 128.0, 432.0, 252.0);
    }

    draw_line(pixmap, 24.0, 392.0, 456.0, 392.0, c_line(), 1.5);
    if let Some(first) = summary.upcoming.first() {
        let same_day = summary
            .upcoming
            .iter()
            .filter(|i| i.next_date == first.next_date)
            .count()
            .saturating_sub(1);
        let mut status = if first.remaining_days == 0 {
            "今天".to_string()
        } else {
            format!("还有 {} 天", first.remaining_days)
        };
        if same_day > 0 {
            status.push_str(&format!(" · 另有{same_day}项"));
        }
        let status_w = text.measure_width(&status, 15.0);
        text.draw_text(
            pixmap,
            24.0,
            406.0,
            &first.title,
            21.0,
            [255, 0, 0],
            Some((420.0 - status_w).max(80.0)),
            Align::Left,
        );
        text.draw_text(
            pixmap,
            456.0 - status_w - 4.0,
            410.0,
            &status,
            15.0,
            [0, 0, 0],
            Some(status_w + 10.0),
            Align::Left,
        );
    } else {
        text.draw_text(pixmap, 24.0, 406.0, "暂无重要日期", 20.0, [0, 0, 0], None, Align::Left);
    }

    // 5. Right Pane: Month Calendar + Tasks
    draw_line(pixmap, 476.0, 128.0, 476.0, 456.0, c_line(), 1.5);
    text.draw_text(
        pixmap,
        494.0,
        126.0,
        &format!("{:02} / 本月日历", today.month()),
        18.0,
        [0, 0, 0],
        None,
        Align::Left,
    );

    for (col, label) in ["一", "二", "三", "四", "五", "六", "日"].iter().enumerate() {
        let cx = 494.0 + col as f32 * 40.0;
        let color = if col >= 5 { [255, 0, 0] } else { [0, 0, 0] };
        text.draw_text(pixmap, cx, 153.0, label, 13.0, color, Some(36.0), Align::Center);
    }

    let weeks = month_calendar_grid(today.year(), today.month());
    let row_h = if weeks.len() >= 6 { 20.0 } else { 23.0 };
    for (row, week) in weeks.iter().enumerate() {
        for (col, num_opt) in week.iter().enumerate() {
            let Some(day_num) = num_opt else { continue };
            let cx = 494.0 + col as f32 * 40.0;
            let cy = 176.0 + row as f32 * row_h;
            if *day_num == today.day() {
                stroke_rect(pixmap, cx + 2.0, cy - 1.0, 32.0, 19.0, c_red(), 2.0);
            }
            let color = if col >= 5 { [255, 0, 0] } else { [0, 0, 0] };
            text.draw_text(
                pixmap,
                cx,
                cy,
                &day_num.to_string(),
                16.0,
                color,
                Some(36.0),
                Align::Center,
            );
            let iso = format!("{:04}-{:02}-{:02}", today.year(), today.month(), day_num);
            if summary.marked_dates.contains(&iso) {
                fill_circle(pixmap, cx + 31.0, cy + 2.0, 2.5, c_red());
            }
        }
    }

    draw_line(pixmap, 494.0, 310.0, 776.0, 310.0, c_line(), 1.5);
    text.draw_text(pixmap, 494.0, 322.0, "最近要做的事", 19.0, [0, 0, 0], None, Align::Left);
    if input.tasks.len() > 3 {
        text.draw_text(
            pixmap,
            664.0,
            326.0,
            &format!("另有 {} 项", input.tasks.len() - 3),
            13.0,
            [0, 0, 0],
            Some(112.0),
            Align::Right,
        );
    }
    if input.tasks.is_empty() {
        text.draw_text(pixmap, 494.0, 358.0, "暂无待办", 18.0, [0, 0, 0], None, Align::Left);
    } else {
        for (idx, task) in input.tasks.iter().take(3).enumerate() {
            let ty = 354.0 + idx as f32 * 32.0;
            stroke_rect(pixmap, 495.0, ty + 4.0, 11.0, 11.0, C_BLACK, 1.5);
            text.draw_text(
                pixmap,
                515.0,
                ty,
                &task.title,
                18.0,
                [0, 0, 0],
                Some(260.0),
                Align::Left,
            );
        }
    }

    Ok(())
}

fn month_calendar_grid(year: i32, month: u32) -> Vec<[Option<u32>; 7]> {
    let first = NaiveDate::from_ymd_opt(year, month, 1).unwrap();
    let next_month = if month == 12 {
        NaiveDate::from_ymd_opt(year + 1, 1, 1).unwrap()
    } else {
        NaiveDate::from_ymd_opt(year, month + 1, 1).unwrap()
    };
    let total_days = (next_month - first).num_days() as u32;
    let first_col = first.weekday().num_days_from_monday() as usize;

    let mut weeks = Vec::new();
    let mut current = [None; 7];
    let mut col = first_col;
    for d in 1..=total_days {
        current[col] = Some(d);
        col += 1;
        if col == 7 {
            weeks.push(current);
            current = [None; 7];
            col = 0;
        }
    }
    if col > 0 {
        weeks.push(current);
    }
    weeks
}

fn blit_cover(
    pixmap: &mut Pixmap,
    src: &DynamicImage,
    dx: u32,
    dy: u32,
    dw: u32,
    dh: u32,
    focus: &CropFocus,
) {
    let rgb = src.to_rgb8();
    let sw = rgb.width() as f32;
    let sh = rgb.height() as f32;
    let scale = (dw as f32 / sw).max(dh as f32 / sh);
    let rw = (sw * scale).round().max(dw as f32) as u32;
    let rh = (sh * scale).round().max(dh as f32) as u32;
    let resized = image::imageops::resize(&rgb, rw, rh, FilterType::Lanczos3);
    let cx = ((rw.saturating_sub(dw)) as f32 * focus.focus_x.clamp(0.0, 1.0)).round() as u32;
    let cy = ((rh.saturating_sub(dh)) as f32 * focus.focus_y.clamp(0.0, 1.0)).round() as u32;

    let pw = pixmap.width();
    let pixels = pixmap.pixels_mut();
    for y in 0..dh {
        for x in 0..dw {
            let p = resized.get_pixel(cx + x, cy + y);
            let idx = (dy + y) as usize * pw as usize + (dx + x) as usize;
            if let Some(pm) = tiny_skia::PremultipliedColorU8::from_rgba(p[0], p[1], p[2], 255) {
                pixels[idx] = pm;
            }
        }
    }
}

fn draw_photo_placeholder(
    pixmap: &mut Pixmap,
    text: &mut TextEngine,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
) {
    fill_rect(pixmap, x, y, w, h, c_placeholder());
    stroke_rect(pixmap, x, y, w, h, c_line(), 1.5);
    text.draw_text(
        pixmap,
        x,
        y + h * 0.36,
        "家庭照片",
        24.0,
        [0, 0, 0],
        Some(w),
        Align::Center,
    );
    text.draw_text(
        pixmap,
        x,
        y + h * 0.54,
        "请在服务端管理端上传并下发照片",
        15.0,
        [0, 0, 0],
        Some(w),
        Align::Center,
    );
}

fn fill_rect(pixmap: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, color: Color) {
    let Some(rect) = Rect::from_xywh(x, y, w, h) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = false;
    pixmap.fill_rect(rect, &paint, Transform::identity(), None);
}

fn stroke_rect(pixmap: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, color: Color, width: f32) {
    let Some(rect) = Rect::from_xywh(x, y, w, h) else {
        return;
    };
    let path = PathBuilder::from_rect(rect);
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = false;
    let stroke = Stroke {
        width,
        ..Default::default()
    };
    pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
}

fn draw_line(pixmap: &mut Pixmap, x1: f32, y1: f32, x2: f32, y2: f32, color: Color, width: f32) {
    let mut pb = PathBuilder::new();
    pb.move_to(x1, y1);
    pb.line_to(x2, y2);
    let Some(path) = pb.finish() else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = true;
    let stroke = Stroke {
        width,
        line_cap: LineCap::Round,
        ..Default::default()
    };
    pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
}

fn fill_circle(pixmap: &mut Pixmap, cx: f32, cy: f32, r: f32, color: Color) {
    let Some(path) = PathBuilder::from_circle(cx, cy, r) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = true;
    pixmap.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
}

fn stroke_circle(pixmap: &mut Pixmap, cx: f32, cy: f32, r: f32, color: Color, width: f32) {
    let Some(path) = PathBuilder::from_circle(cx, cy, r) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(color);
    paint.anti_alias = true;
    let stroke = Stroke {
        width,
        ..Default::default()
    };
    pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
}

fn draw_battery_icon(
    pixmap: &mut Pixmap,
    x: f32,
    y: f32,
    pct: u8,
    charging: bool,
    low_thr: u8,
) {
    let border = if !charging && pct <= low_thr {
        c_red()
    } else {
        C_BLACK
    };
    stroke_rect(pixmap, x, y, 26.0, 14.0, border, 1.5);
    fill_rect(pixmap, x + 26.0, y + 4.0, 3.0, 6.0, border);
    let fill_w = ((pct.min(100) as f32 / 100.0) * 20.0).max(2.0);
    let fill_c = if charging {
        c_green()
    } else if pct <= low_thr {
        c_red()
    } else {
        C_BLACK
    };
    fill_rect(pixmap, x + 3.0, y + 3.0, fill_w, 8.0, fill_c);
}

fn draw_weather_icon(pixmap: &mut Pixmap, x: f32, y: f32, code: i32, size: f32) {
    let s = size / 24.0;
    let draw_sun = |pixmap: &mut Pixmap, cx: f32, cy: f32, r: f32| {
        fill_circle(pixmap, cx, cy, r, c_yellow());
        stroke_circle(pixmap, cx, cy, r, C_BLACK, 1.4 * s);
        for deg in (0..360).step_by(45) {
            let rad = (deg as f32).to_radians();
            draw_line(
                pixmap,
                cx + rad.cos() * (r + 2.0 * s),
                cy + rad.sin() * (r + 2.0 * s),
                cx + rad.cos() * (r + 4.5 * s),
                cy + rad.sin() * (r + 4.5 * s),
                C_BLACK,
                1.3 * s,
            );
        }
    };
    let draw_cloud = |pixmap: &mut Pixmap, ox: f32, oy: f32| {
        fill_circle(pixmap, ox + 7.0 * s, oy + 12.0 * s, 4.5 * s, C_WHITE);
        fill_circle(pixmap, ox + 12.0 * s, oy + 9.5 * s, 5.5 * s, C_WHITE);
        fill_circle(pixmap, ox + 17.0 * s, oy + 12.0 * s, 4.2 * s, C_WHITE);
        fill_rect(pixmap, ox + 7.0 * s, oy + 11.5 * s, 10.0 * s, 5.0 * s, C_WHITE);
        stroke_circle(pixmap, ox + 7.0 * s, oy + 12.0 * s, 4.5 * s, C_BLACK, 1.3 * s);
        stroke_circle(pixmap, ox + 12.0 * s, oy + 9.5 * s, 5.5 * s, C_BLACK, 1.3 * s);
        stroke_circle(pixmap, ox + 17.0 * s, oy + 12.0 * s, 4.2 * s, C_BLACK, 1.3 * s);
        draw_line(pixmap, ox + 6.5 * s, oy + 16.5 * s, ox + 17.5 * s, oy + 16.5 * s, C_BLACK, 1.4 * s);
    };

    match code {
        0 => draw_sun(pixmap, x + 12.0 * s, y + 12.0 * s, 5.0 * s),
        1 | 2 => {
            draw_sun(pixmap, x + 16.0 * s, y + 7.5 * s, 3.6 * s);
            draw_cloud(pixmap, x, y);
        }
        3 | 45 | 48 => {
            draw_cloud(pixmap, x, y);
            if code >= 45 {
                draw_line(pixmap, x + 4.0 * s, y + 19.5 * s, x + 18.0 * s, y + 19.5 * s, C_BLACK, 1.4 * s);
                draw_line(pixmap, x + 7.0 * s, y + 22.0 * s, x + 20.0 * s, y + 22.0 * s, C_BLACK, 1.4 * s);
            }
        }
        51..=67 | 80..=82 => {
            draw_cloud(pixmap, x, y - 1.5 * s);
            for dx in [7.5, 12.0, 16.5] {
                draw_line(
                    pixmap,
                    x + dx * s,
                    y + 17.5 * s,
                    x + (dx - 1.5) * s,
                    y + 22.0 * s,
                    c_blue(),
                    1.6 * s,
                );
            }
        }
        71..=77 | 85..=86 => {
            draw_cloud(pixmap, x, y - 1.5 * s);
            for cx in [8.0, 13.0, 17.5] {
                fill_circle(pixmap, x + cx * s, y + 19.5 * s, 1.5 * s, c_blue());
            }
        }
        95..=99 => {
            draw_cloud(pixmap, x, y - 2.0 * s);
            draw_line(pixmap, x + 13.0 * s, y + 15.5 * s, x + 10.0 * s, y + 19.5 * s, c_red(), 1.8 * s);
            draw_line(pixmap, x + 10.0 * s, y + 19.5 * s, x + 14.0 * s, y + 19.5 * s, c_red(), 1.8 * s);
            draw_line(pixmap, x + 14.0 * s, y + 19.5 * s, x + 11.0 * s, y + 23.5 * s, c_red(), 1.8 * s);
        }
        _ => {
            stroke_circle(pixmap, x + 12.0 * s, y + 12.0 * s, 7.0 * s, C_BLACK, 1.5 * s);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{DeviceRecord, LocalAdminPolicy};
    use crate::schedule::SleepPolicy;
    use crate::weather::DailyForecastView;

    #[test]
    fn renders_calendar_and_photo_modes_800x480() {
        let renderer = Renderer::new().unwrap();
        let dev = DeviceRecord {
            id: "frame-01".into(),
            name: "客厅相框".into(),
            sign_pubkey_hex: String::new(),
            kx_pubkey_hex: String::new(),
            enabled: true,
            timezone: "Asia/Shanghai".into(),
            weather_city_name: "杭州".into(),
            weather_lat: 30.27,
            weather_lon: 120.16,
            forecast_days: 4,
            display_mode: "calendar".into(),
            album_id: "default".into(),
            selected_photo_id: None,
            rotation: 0,
            sleep_policy: SleepPolicy::default(),
            local_policy: LocalAdminPolicy::default(),
            config_revision: 1,
            frame_sequence: 0,
            last_seen_at: None,
            telemetry: Some(DeviceTelemetry {
                battery_mv: Some(3650),
                battery_pct: Some(12),
                charging: Some(false),
                rssi: Some(-62),
                indoor_temp_c: Some(23.4),
                indoor_hum_pct: Some(48.0),
                wake_reason: Some("timer".into()),
                fw_version: Some("0.1.0".into()),
                displayed_sha256: None,
                last_sync_id: None,
                last_sync_status: None,
                local_config_revision: Some(1),
                reported_at: Utc::now().to_rfc3339(),
            }),
            current_frame_sha256: None,
            target_fw_version: None,
            created_at: String::new(),
            updated_at: String::new(),
        };
        let weather = WeatherView {
            city: "杭州".into(),
            available: true,
            stale: false,
            current_temp: "17°".into(),
            current_condition: "晴间多云".into(),
            current_code: 1,
            daily: vec![
                DailyForecastView {
                    date: "2026-11-22".into(),
                    weekday_label: "今天".into(),
                    weather_code: 1,
                    condition: "晴间多云".into(),
                    temp_min: 9,
                    temp_max: 18,
                    temp_range: "9/18°".into(),
                },
                DailyForecastView {
                    date: "2026-11-23".into(),
                    weekday_label: "明天".into(),
                    weather_code: 61,
                    condition: "小雨".into(),
                    temp_min: 8,
                    temp_max: 15,
                    temp_range: "8/15°".into(),
                },
            ],
        };
        let tasks = vec![TaskRecord {
            id: 1,
            device_id: None,
            title: "买新鲜水果和牛奶".into(),
            created_at: String::new(),
        }];
        let img = renderer
            .render_device_frame(&RenderInput {
                device: &dev,
                now_utc: Utc::now(),
                weather: &weather,
                photo_path: None,
                photo_crop: None,
                tasks: &tasks,
                events: &[],
            })
            .unwrap();
        assert_eq!(img.width(), 800);
        assert_eq!(img.height(), 480);

        let mut photo_dev = dev.clone();
        photo_dev.display_mode = "photo".into();
        let photo_img = renderer
            .render_device_frame(&RenderInput {
                device: &photo_dev,
                now_utc: Utc::now(),
                weather: &weather,
                photo_path: None,
                photo_crop: None,
                tasks: &tasks,
                events: &[],
            })
            .unwrap();
        assert_eq!(photo_img.width(), 800);
        assert_eq!(photo_img.height(), 480);
    }
}
