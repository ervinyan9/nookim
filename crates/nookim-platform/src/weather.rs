use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::Deserialize;

const WEATHER_CACHE_TTL: Duration = Duration::from_secs(30 * 60);
const HTTP_TIMEOUT: Duration = Duration::from_secs(4);

#[derive(Debug, Deserialize)]
struct IpWhoResponse {
    success: Option<bool>,
    latitude: Option<f64>,
    longitude: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct OpenMeteoResponse {
    current: Option<OpenMeteoCurrent>,
}

#[derive(Debug, Deserialize)]
struct OpenMeteoCurrent {
    temperature_2m: Option<f64>,
}

static WEATHER_CACHE: OnceLock<Mutex<Option<(Instant, String)>>> = OnceLock::new();

pub(crate) fn parse_ipwho_coords(json: &str) -> Option<(f64, f64)> {
    let parsed: IpWhoResponse = serde_json::from_str(json).ok()?;
    if parsed.success == Some(false) {
        return None;
    }
    let lat = parsed.latitude?;
    let lon = parsed.longitude?;
    if !lat.is_finite() || !lon.is_finite() || !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        return None;
    }
    Some((lat, lon))
}

pub(crate) fn parse_open_meteo_temp_short(json: &str) -> Option<String> {
    let parsed: OpenMeteoResponse = serde_json::from_str(json).ok()?;
    let temp = parsed.current?.temperature_2m?;
    if !temp.is_finite() || !(-100.0..=100.0).contains(&temp) {
        return None;
    }
    let rounded = temp.round() as i32;
    Some(format!("{rounded}°C"))
}

fn fetch_json_body(url: &str) -> Option<String> {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(HTTP_TIMEOUT))
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::NativeTls)
                .build(),
        )
        .build();
    let agent = ureq::Agent::new_with_config(config);
    let mut resp = agent.get(url).call().ok()?;
    resp.body_mut().read_to_string().ok()
}

pub fn fetch_local_temp_short_http() -> Option<String> {
    let cache = WEATHER_CACHE.get_or_init(|| Mutex::new(None));
    if let Ok(guard) = cache.lock()
        && let Some((fetched_at, ref temp)) = *guard
        && fetched_at.elapsed() < WEATHER_CACHE_TTL
    {
        return Some(temp.clone());
    }

    let ip_json = fetch_json_body("https://ipwho.is/?lang=zh-CN")?;
    let (lat, lon) = parse_ipwho_coords(&ip_json)?;
    let meteo_url = format!(
        "https://api.open-meteo.com/v1/forecast?latitude={lat:.4}&longitude={lon:.4}&current=temperature_2m&timezone=auto"
    );
    let meteo_json = fetch_json_body(&meteo_url)?;
    let formatted = parse_open_meteo_temp_short(&meteo_json)?;

    if let Ok(mut guard) = cache.lock() {
        *guard = Some((Instant::now(), formatted.clone()));
    }
    Some(formatted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ipwho_valid_and_failed_payloads() {
        assert_eq!(
            parse_ipwho_coords(r#"{"success":true,"latitude":31.2304,"longitude":121.4737}"#),
            Some((31.2304, 121.4737))
        );
        assert_eq!(
            parse_ipwho_coords(r#"{"success":false,"message":"reserved range"}"#),
            None
        );
        assert_eq!(
            parse_ipwho_coords(r#"{"success":true,"latitude":120.0,"longitude":10.0}"#),
            None
        );
    }

    #[test]
    fn parses_open_meteo_temperature_short() {
        assert_eq!(
            parse_open_meteo_temp_short(r#"{"current":{"temperature_2m":17.6}}"#),
            Some("18°C".to_string())
        );
        assert_eq!(
            parse_open_meteo_temp_short(r#"{"current":{"temperature_2m":-3.2}}"#),
            Some("-3°C".to_string())
        );
        assert_eq!(parse_open_meteo_temp_short(r#"{"current":{}}"#), None);
    }
}
