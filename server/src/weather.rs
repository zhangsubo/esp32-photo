//! Open-Meteo single-city current weather + multi-day forecast cache pool.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use chrono::{DateTime, Datelike, NaiveDate, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tracing::{info, warn};

use crate::db::{Database, WeatherCacheRecord};

pub const REFRESH_INTERVAL: Duration = Duration::from_secs(30 * 60);
pub const STALE_AFTER_SECS: i64 = 30 * 60;
pub const MAX_CACHE_AGE_SECS: i64 = 6 * 3600;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DailyForecast {
    pub date: String,
    pub weather_code: i32,
    pub condition: String,
    pub temp_min_c: f32,
    pub temp_max_c: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WeatherForecast {
    pub city: String,
    pub current_temp_c: f32,
    pub current_code: i32,
    pub current_condition: String,
    pub current_time: String,
    pub daily: Vec<DailyForecast>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DailyForecastView {
    pub date: String,
    pub weekday_label: String,
    pub weather_code: i32,
    pub condition: String,
    pub temp_min: i32,
    pub temp_max: i32,
    pub temp_range: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WeatherView {
    pub city: String,
    pub available: bool,
    pub stale: bool,
    pub current_temp: String,
    pub current_condition: String,
    pub current_code: i32,
    pub daily: Vec<DailyForecastView>,
}

pub fn coord_key(lat: f64, lon: f64) -> String {
    format!("{lat:.2},{lon:.2}")
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ResolvedCity {
    pub city_name: String,
    pub lat: f64,
    pub lon: f64,
}

const BUILTIN_CITIES: &[(&str, f64, f64)] = &[
    // 直辖市 & 特别行政区 & 省会/首府
    ("北京", 39.9042, 116.4074),
    ("上海", 31.2304, 121.4737),
    ("天津", 39.0842, 117.2009),
    ("重庆", 29.5630, 106.5516),
    ("香港", 22.3193, 114.1694),
    ("澳门", 22.1987, 113.5439),
    ("台北", 25.0330, 121.5654),
    ("高雄", 22.6273, 120.3014),
    ("台中", 24.1477, 120.6736),
    ("广州", 23.1291, 113.2644),
    ("深圳", 22.5431, 114.0579),
    ("杭州", 30.2741, 120.1551),
    ("南京", 32.0603, 118.7969),
    ("成都", 30.5728, 104.0668),
    ("武汉", 30.5928, 114.3055),
    ("西安", 34.3416, 108.9398),
    ("郑州", 34.7466, 113.6253),
    ("长沙", 28.2282, 112.9388),
    ("沈阳", 41.8057, 123.4315),
    ("长春", 43.8171, 125.3235),
    ("哈尔滨", 45.8038, 126.5349),
    ("石家庄", 38.0428, 114.5149),
    ("太原", 37.8706, 112.5489),
    ("呼和浩特", 40.8426, 111.7492),
    ("济南", 36.6512, 117.1201),
    ("合肥", 31.8206, 117.2272),
    ("南昌", 28.6829, 115.8582),
    ("福州", 26.0745, 119.2965),
    ("南宁", 22.8170, 108.3665),
    ("海口", 20.0440, 110.1983),
    ("贵阳", 26.6470, 106.6302),
    ("昆明", 25.0389, 102.7183),
    ("拉萨", 29.6500, 91.1000),
    ("兰州", 36.0611, 103.8343),
    ("西宁", 36.6171, 101.7782),
    ("银川", 38.4872, 106.2309),
    ("乌鲁木齐", 43.8256, 87.6168),
    // 计划单列市 & 热门地级市
    ("苏州", 31.2989, 120.5853),
    ("无锡", 31.4912, 120.3119),
    ("常州", 31.8107, 119.9741),
    ("南通", 31.9802, 120.8943),
    ("扬州", 32.3942, 119.4129),
    ("徐州", 34.2058, 117.2841),
    ("镇江", 32.1879, 119.4258),
    ("盐城", 33.3474, 120.1636),
    ("淮安", 33.6104, 119.0153),
    ("连云港", 34.5967, 119.2216),
    ("宁波", 29.8683, 121.5440),
    ("温州", 27.9938, 120.6994),
    ("嘉兴", 30.7468, 120.7555),
    ("湖州", 30.8943, 120.0868),
    ("绍兴", 30.0302, 120.5802),
    ("金华", 29.0791, 119.6474),
    ("台州", 28.6564, 121.4208),
    ("舟山", 29.9855, 122.2072),
    ("厦门", 24.4798, 118.0894),
    ("泉州", 24.8741, 118.6757),
    ("漳州", 24.5130, 117.6471),
    ("青岛", 36.0671, 120.3826),
    ("烟台", 37.4638, 121.4479),
    ("威海", 37.5131, 122.1204),
    ("潍坊", 36.7069, 119.1618),
    ("临沂", 35.1047, 118.3564),
    ("淄博", 36.8135, 118.0550),
    ("济宁", 35.4149, 116.5871),
    ("大连", 38.9140, 121.6147),
    ("佛山", 23.0215, 113.1214),
    ("东莞", 23.0207, 113.7518),
    ("珠海", 22.2710, 113.5767),
    ("中山", 22.5176, 113.3928),
    ("惠州", 23.1118, 114.4162),
    ("江门", 22.5787, 113.0815),
    ("湛江", 21.2707, 110.3594),
    ("汕头", 23.3541, 116.6820),
    ("三亚", 18.2528, 109.5119),
    ("桂林", 25.2736, 110.2902),
    ("柳州", 24.3264, 109.4281),
    ("北海", 21.4813, 109.1199),
    ("洛阳", 34.6197, 112.4540),
    ("开封", 34.7973, 114.3076),
    ("襄阳", 32.0090, 112.1224),
    ("宜昌", 30.6919, 111.2865),
    ("株洲", 27.8274, 113.1338),
    ("岳阳", 29.3571, 113.1289),
    ("张家界", 29.1171, 110.4792),
    ("芜湖", 31.3529, 118.4329),
    ("黄山", 29.7147, 118.3375),
    ("景德镇", 29.2688, 117.1784),
    ("九江", 29.7051, 116.0019),
    ("绵阳", 31.4675, 104.6791),
    ("乐山", 29.5521, 103.7656),
    ("大理", 25.6065, 100.2676),
    ("丽江", 26.8550, 100.2278),
    ("遵义", 27.7254, 106.9272),
    ("唐山", 39.6305, 118.1806),
    ("保定", 38.8740, 115.4646),
    ("秦皇岛", 39.9354, 119.6005),
    ("包头", 40.6574, 109.8404),
    ("大同", 40.0768, 113.3001),
    ("延安", 36.5854, 109.4898),
    ("咸阳", 34.3296, 108.7090),
    ("吉林", 43.8378, 126.5496),
    ("大庆", 46.5893, 125.1037),
    ("敦煌", 40.1421, 94.6619),
    ("喀什", 39.4677, 75.9898),
    // 常见海外城市（中英文）
    ("东京", 35.6762, 139.6503),
    ("大阪", 34.6937, 135.5023),
    ("京都", 35.0116, 135.7681),
    ("首尔", 37.5665, 126.9780),
    ("新加坡", 1.3521, 103.8198),
    ("曼谷", 13.7563, 100.5018),
    ("吉隆坡", 3.1390, 101.6869),
    ("伦敦", 51.5074, -0.1278),
    ("巴黎", 48.8566, 2.3522),
    ("柏林", 52.5200, 13.4050),
    ("罗马", 41.9028, 12.4964),
    ("纽约", 40.7128, -74.0060),
    ("洛杉矶", 34.0522, -118.2437),
    ("旧金山", 37.7749, -122.4194),
    ("西雅图", 47.6062, -122.3321),
    ("悉尼", -33.8688, 151.2093),
    ("墨尔本", -37.8136, 144.9631),
    ("温哥华", 49.2827, -123.1207),
    ("多伦多", 43.6532, -79.3832),
    ("Beijing", 39.9042, 116.4074),
    ("Shanghai", 31.2304, 121.4737),
    ("Hangzhou", 30.2741, 120.1551),
    ("Shenzhen", 22.5431, 114.0579),
    ("Guangzhou", 23.1291, 113.2644),
    ("Chengdu", 30.5728, 104.0668),
    ("Tokyo", 35.6762, 139.6503),
    ("Seoul", 37.5665, 126.9780),
    ("Singapore", 1.3521, 103.8198),
    ("London", 51.5074, -0.1278),
    ("Paris", 48.8566, 2.3522),
    ("New York", 40.7128, -74.0060),
    ("San Francisco", 37.7749, -122.4194),
    ("Sydney", -33.8688, 151.2093),
];

pub fn normalize_city_query(raw: &str) -> String {
    let trimmed = raw.trim();
    for suffix in ["特别行政区", "市"] {
        if let Some(stripped) = trimmed.strip_suffix(suffix) {
            if stripped.chars().count() >= 2 {
                return stripped.trim().to_string();
            }
        }
    }
    trimmed.to_string()
}

pub fn lookup_builtin_city(city: &str) -> Option<ResolvedCity> {
    let trimmed = city.trim();
    if trimmed.is_empty() {
        return None;
    }
    let normalized = normalize_city_query(trimmed);
    for candidate in [trimmed, normalized.as_str()] {
        for &(name, lat, lon) in BUILTIN_CITIES {
            if name.eq_ignore_ascii_case(candidate) || name == candidate {
                return Some(ResolvedCity {
                    city_name: normalized.clone(),
                    lat,
                    lon,
                });
            }
        }
    }
    None
}

fn contains_cjk(s: &str) -> bool {
    s.chars().any(|c| ('\u{4E00}'..='\u{9FFF}').contains(&c))
}

pub fn parse_open_meteo_geocoding_response(
    query: &str,
    payload: &serde_json::Value,
) -> Option<ResolvedCity> {
    let results = payload.get("results")?.as_array()?;
    let prefer_cn = contains_cjk(query);
    let mut fallback: Option<ResolvedCity> = None;

    for item in results {
        let Some(lat) = item
            .get("latitude")
            .and_then(|v| v.as_f64())
            .filter(|v| v.is_finite() && (-90.0..=90.0).contains(v))
        else {
            continue;
        };
        let Some(lon) = item
            .get("longitude")
            .and_then(|v| v.as_f64())
            .filter(|v| v.is_finite() && (-180.0..=180.0).contains(v))
        else {
            continue;
        };
        let name = item
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(query)
            .to_string();
        let cc = item
            .get("country_code")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let resolved = ResolvedCity {
            city_name: name,
            lat,
            lon,
        };
        if prefer_cn && matches!(cc, "CN" | "HK" | "MO" | "TW") {
            return Some(resolved);
        }
        if fallback.is_none() {
            fallback = Some(resolved);
        }
    }
    fallback
}

async fn query_open_meteo_geocoding(
    client: &reqwest::Client,
    query: &str,
) -> Result<Option<ResolvedCity>> {
    let resp = client
        .get("https://geocoding-api.open-meteo.com/v1/search")
        .query(&[
            ("name", query),
            ("count", "5"),
            ("language", "zh"),
            ("format", "json"),
        ])
        .send()
        .await?
        .error_for_status()?;
    let payload: serde_json::Value = resp.json().await?;
    Ok(parse_open_meteo_geocoding_response(query, &payload))
}

pub async fn resolve_city_coordinates(
    db: &Database,
    client: &reqwest::Client,
    city_name: &str,
) -> Result<ResolvedCity> {
    let trimmed = city_name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 64 {
        return Err(anyhow!("天气城市名须为 1-64 个字符"));
    }

    if let Some(hit) = lookup_builtin_city(trimmed) {
        return Ok(hit);
    }

    let normalized = normalize_city_query(trimmed);
    for key in [trimmed, normalized.as_str()] {
        if let Ok(Some((resolved_name, lat, lon))) = db.get_cached_city_geo(key) {
            return Ok(ResolvedCity {
                city_name: resolved_name,
                lat,
                lon,
            });
        }
    }

    let mut queries = vec![trimmed.to_string()];
    if normalized != trimmed {
        queries.push(normalized.clone());
    } else if let Some(stripped) = trimmed
        .strip_suffix('区')
        .or_else(|| trimmed.strip_suffix('县'))
    {
        if stripped.chars().count() >= 2 {
            queries.push(stripped.to_string());
        }
    }

    for q in queries {
        match query_open_meteo_geocoding(client, &q).await {
            Ok(Some(resolved)) => {
                let _ = db.save_cached_city_geo(trimmed, &resolved.city_name, resolved.lat, resolved.lon);
                if normalized != trimmed {
                    let _ = db.save_cached_city_geo(
                        &normalized,
                        &resolved.city_name,
                        resolved.lat,
                        resolved.lon,
                    );
                }
                return Ok(resolved);
            }
            Ok(None) => {}
            Err(err) => {
                warn!("open-meteo geocoding failed for {q}: {err}");
            }
        }
    }

    Err(anyhow!(
        "无法识别城市「{trimmed}」的地理位置，请检查城市名称（如：杭州、北京、上海）或确认服务器网络可访问地理编码服务"
    ))
}

pub fn wmo_condition(code: i32) -> &'static str {
    match code {
        0 => "晴",
        1 => "晴间多云",
        2 => "多云",
        3 => "阴",
        45 => "雾",
        48 => "雾凇",
        51 => "小毛毛雨",
        53 => "毛毛雨",
        55 => "强毛毛雨",
        56 | 57 => "冻毛毛雨",
        61 => "小雨",
        63 => "中雨",
        65 => "大雨",
        66 | 67 => "冻雨",
        71 => "小雪",
        73 => "中雪",
        75 => "大雪",
        77 => "雪粒",
        80 => "阵雨",
        81 => "较强阵雨",
        82 => "强阵雨",
        85 => "阵雪",
        86 => "强阵雪",
        95 => "雷阵雨",
        96 | 99 => "雷雨冰雹",
        97 => "强雷雨",
        _ => "天气未知",
    }
}

fn round_temp(v: f32) -> i32 {
    let r = v.round() as i32;
    if r == 0 {
        0
    } else {
        r
    }
}

fn weekday_cn(date: NaiveDate, today: NaiveDate) -> String {
    if date == today {
        return "今天".into();
    }
    if date == today.succ_opt().unwrap_or(today) {
        return "明天".into();
    }
    let idx = date.weekday().num_days_from_monday() as usize;
    const NAMES: [&str; 7] = ["周一", "周二", "周三", "周四", "周五", "周六", "周日"];
    NAMES[idx].into()
}

pub fn parse_open_meteo_response(
    city_name: &str,
    payload: &serde_json::Value,
) -> Result<WeatherForecast> {
    let current = payload
        .get("current")
        .context("missing current block in weather payload")?;
    let current_temp_c = current
        .get("temperature_2m")
        .and_then(|v| v.as_f64())
        .filter(|v| v.is_finite())
        .context("invalid current.temperature_2m")? as f32;
    let current_code = current
        .get("weather_code")
        .and_then(|v| v.as_i64())
        .context("invalid current.weather_code")? as i32;
    let current_time = current
        .get("time")
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string();

    let daily_obj = payload
        .get("daily")
        .context("missing daily block in weather payload")?;
    let times = daily_obj
        .get("time")
        .and_then(|v| v.as_array())
        .context("missing daily.time")?;
    let codes = daily_obj
        .get("weather_code")
        .and_then(|v| v.as_array())
        .context("missing daily.weather_code")?;
    let maxs = daily_obj
        .get("temperature_2m_max")
        .and_then(|v| v.as_array())
        .context("missing daily.temperature_2m_max")?;
    let mins = daily_obj
        .get("temperature_2m_min")
        .and_then(|v| v.as_array())
        .context("missing daily.temperature_2m_min")?;

    let count = times
        .len()
        .min(codes.len())
        .min(maxs.len())
        .min(mins.len());
    let mut daily = Vec::with_capacity(count);
    for i in 0..count {
        let Some(date) = times[i].as_str() else {
            continue;
        };
        let Some(code) = codes[i].as_i64() else {
            continue;
        };
        let Some(tmax) = maxs[i].as_f64().filter(|v| v.is_finite()) else {
            continue;
        };
        let Some(tmin) = mins[i].as_f64().filter(|v| v.is_finite()) else {
            continue;
        };
        let wcode = code as i32;
        daily.push(DailyForecast {
            date: date.to_string(),
            weather_code: wcode,
            condition: wmo_condition(wcode).to_string(),
            temp_min_c: tmin as f32,
            temp_max_c: tmax as f32,
        });
    }

    Ok(WeatherForecast {
        city: city_name.to_string(),
        current_temp_c,
        current_code,
        current_condition: wmo_condition(current_code).to_string(),
        current_time,
        daily,
    })
}

pub fn build_weather_view(
    city_name: &str,
    record: Option<&WeatherCacheRecord>,
    forecast_days: usize,
    tz: Tz,
    now_utc: DateTime<Utc>,
) -> WeatherView {
    let mut view = WeatherView {
        city: city_name.to_string(),
        available: false,
        stale: false,
        current_temp: "—".into(),
        current_condition: "天气暂不可用".into(),
        current_code: -1,
        daily: Vec::new(),
    };

    let Some(rec) = record else {
        return view;
    };
    let Some(payload_json) = rec.payload_json.as_deref() else {
        return view;
    };
    let Some(fetched_at_str) = rec.fetched_at.as_deref() else {
        return view;
    };
    let Ok(fetched_at) = DateTime::parse_from_rfc3339(fetched_at_str) else {
        return view;
    };
    let age_secs = (now_utc - fetched_at.with_timezone(&Utc)).num_seconds();
    if age_secs > MAX_CACHE_AGE_SECS || age_secs < -300 {
        return view;
    }
    let Ok(forecast) = serde_json::from_str::<WeatherForecast>(payload_json) else {
        return view;
    };

    let local_today = now_utc.with_timezone(&tz).date_naive();
    let max_days = forecast_days.clamp(1, 5);
    let mut daily_views = Vec::new();
    for item in forecast.daily.iter() {
        let Ok(d) = NaiveDate::parse_from_str(&item.date, "%Y-%m-%d") else {
            continue;
        };
        if d < local_today {
            continue;
        }
        let tmin = round_temp(item.temp_min_c);
        let tmax = round_temp(item.temp_max_c);
        daily_views.push(DailyForecastView {
            date: item.date.clone(),
            weekday_label: weekday_cn(d, local_today),
            weather_code: item.weather_code,
            condition: item.condition.clone(),
            temp_min: tmin,
            temp_max: tmax,
            temp_range: format!("{tmin}/{tmax}°"),
        });
        if daily_views.len() >= max_days {
            break;
        }
    }

    view.available = true;
    view.stale = rec.failed || age_secs > STALE_AFTER_SECS;
    view.current_temp = format!("{}°", round_temp(forecast.current_temp_c));
    view.current_condition = forecast.current_condition;
    view.current_code = forecast.current_code;
    view.daily = daily_views;
    view
}

pub async fn fetch_city_weather(
    client: &reqwest::Client,
    city_name: &str,
    lat: f64,
    lon: f64,
    timezone: &str,
) -> Result<WeatherForecast> {
    let resp = client
        .get("https://api.open-meteo.com/v1/forecast")
        .query(&[
            ("latitude", lat.to_string()),
            ("longitude", lon.to_string()),
            ("current", "temperature_2m,weather_code".to_string()),
            (
                "daily",
                "weather_code,temperature_2m_max,temperature_2m_min".to_string(),
            ),
            ("forecast_days", "5".to_string()),
            ("temperature_unit", "celsius".to_string()),
            ("timezone", timezone.to_string()),
        ])
        .send()
        .await?
        .error_for_status()?;
    let payload: serde_json::Value = resp.json().await?;
    parse_open_meteo_response(city_name, &payload)
}

pub async fn refresh_all_device_weather(db: &Database, client: &reqwest::Client) {
    let targets = match db.list_distinct_weather_targets() {
        Ok(t) => t,
        Err(err) => {
            warn!("failed to query weather targets: {err}");
            return;
        }
    };
    let mut seen = HashSet::new();
    for target in targets {
        let key = coord_key(target.lat, target.lon);
        if !seen.insert(key.clone()) {
            continue;
        }
        let now = Utc::now().to_rfc3339();
        match fetch_city_weather(client, &target.city_name, target.lat, target.lon, &target.timezone).await {
            Ok(forecast) => {
                if let Ok(json) = serde_json::to_string(&forecast) {
                    if let Err(err) =
                        db.save_weather_result(&key, &target.city_name, Some(&json), &now, false)
                    {
                        warn!("failed to persist weather cache for {key}: {err}");
                    }
                }
            }
            Err(err) => {
                warn!("weather fetch failed for {} ({key}): {err}", target.city_name);
                let _ = db.save_weather_result(&key, &target.city_name, None, &now, true);
            }
        }
    }
    info!("weather refresh cycle completed ({} distinct coordinates)", seen.len());
}

pub async fn weather_refresh_loop(
    db: Arc<Database>,
    client: reqwest::Client,
    mut shutdown: watch::Receiver<bool>,
) {
    loop {
        refresh_all_device_weather(&db, &client).await;
        tokio::select! {
            _ = tokio::time::sleep(REFRESH_INTERVAL) => {}
            _ = shutdown.changed() => {
                if *shutdown.borrow() {
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_open_meteo_current_and_daily_forecast() {
        let raw = serde_json::json!({
            "timezone": "Asia/Shanghai",
            "current": {
                "time": "2026-11-22T15:00",
                "temperature_2m": 16.6,
                "weather_code": 1
            },
            "daily": {
                "time": ["2026-11-22", "2026-11-23", "2026-11-24", "2026-11-25"],
                "weather_code": [1, 61, 3, 0],
                "temperature_2m_max": [18.4, 15.2, 13.8, 17.1],
                "temperature_2m_min": [9.2, 8.7, 7.1, 6.4]
            }
        });
        let forecast = parse_open_meteo_response("杭州", &raw).unwrap();
        assert_eq!(forecast.city, "杭州");
        assert_eq!(forecast.current_condition, "晴间多云");
        assert_eq!(forecast.daily.len(), 4);
        assert_eq!(forecast.daily[1].condition, "小雨");

        let tz: Tz = "Asia/Shanghai".parse().unwrap();
        let now = DateTime::parse_from_rfc3339("2026-11-22T16:00:00+08:00")
            .unwrap()
            .with_timezone(&Utc);
        let rec = WeatherCacheRecord {
            coord_key: "30.27,120.16".into(),
            city_name: "杭州".into(),
            payload_json: Some(serde_json::to_string(&forecast).unwrap()),
            fetched_at: Some(now.to_rfc3339()),
            attempted_at: now.to_rfc3339(),
            failed: false,
        };
        let view = build_weather_view("杭州", Some(&rec), 4, tz, now);
        assert!(view.available);
        assert!(!view.stale);
        assert_eq!(view.current_temp, "17°");
        assert_eq!(view.daily.len(), 4);
        assert_eq!(view.daily[0].weekday_label, "今天");
        assert_eq!(view.daily[1].weekday_label, "明天");
        assert_eq!(view.daily[1].temp_range, "9/15°");
    }

    #[test]
    fn rejects_expired_weather_cache() {
        let tz: Tz = "Asia/Shanghai".parse().unwrap();
        let now = Utc::now();
        let old = (now - chrono::Duration::hours(7)).to_rfc3339();
        let forecast = WeatherForecast {
            city: "北京".into(),
            current_temp_c: 5.0,
            current_code: 0,
            current_condition: "晴".into(),
            current_time: old.clone(),
            daily: vec![],
        };
        let rec = WeatherCacheRecord {
            coord_key: "39.90,116.40".into(),
            city_name: "北京".into(),
            payload_json: Some(serde_json::to_string(&forecast).unwrap()),
            fetched_at: Some(old.clone()),
            attempted_at: old,
            failed: false,
        };
        let view = build_weather_view("北京", Some(&rec), 4, tz, now);
        assert!(!view.available);
        assert_eq!(view.current_temp, "—");
    }

    #[test]
    fn builtin_city_lookup_normalizes_suffixes_and_case() {
        let hz = lookup_builtin_city("杭州市").unwrap();
        assert_eq!(hz.city_name, "杭州");
        assert!((hz.lat - 30.2741).abs() < 0.01);
        assert!((hz.lon - 120.1551).abs() < 0.01);

        let hk = lookup_builtin_city("香港特别行政区").unwrap();
        assert_eq!(hk.city_name, "香港");

        let tk = lookup_builtin_city("tokyo").unwrap();
        assert!((tk.lat - 35.6762).abs() < 0.01);

        assert!(lookup_builtin_city("不存在的神秘小镇xyz").is_none());
    }

    #[test]
    fn geocoding_parser_prefers_cn_for_cjk_queries() {
        let payload = serde_json::json!({
            "results": [
                { "name": "Suzhou US", "latitude": 10.0, "longitude": 20.0, "country_code": "US" },
                { "name": "苏州", "latitude": 31.2989, "longitude": 120.5853, "country_code": "CN" }
            ]
        });
        let hit = parse_open_meteo_geocoding_response("苏州", &payload).unwrap();
        assert_eq!(hit.city_name, "苏州");
        assert!((hit.lat - 31.2989).abs() < 0.001);

        let empty = serde_json::json!({});
        assert!(parse_open_meteo_geocoding_response("未知", &empty).is_none());
    }
}
