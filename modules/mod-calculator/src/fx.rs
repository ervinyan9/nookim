use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{OnceLock, RwLock};
use std::time::{Duration, Instant, SystemTime};

use crate::eval::{EvalResult, find_conversion_splits, format_number, parse_strict_decimal};

pub const FX_API_URL: &str = "https://open.er-api.com/v6/latest/USD";
pub const CACHE_TTL: Duration = Duration::from_secs(6 * 60 * 60);
const RETRY_BACKOFF: Duration = Duration::from_secs(60);
const HTTP_TIMEOUT: Duration = Duration::from_secs(4);

pub const LABEL_LIVE_CACHE: &str = "汇率 · 实时缓存";
pub const LABEL_OFFLINE_FALLBACK: &str = "汇率 · 离线参考";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Currency {
    Usd,
    Cny,
    Eur,
    Jpy,
    Hkd,
    Gbp,
    Twd,
    Krw,
    Sgd,
    Aud,
    Cad,
}

impl Currency {
    pub const COUNT: usize = 11;

    const ALL: [Self; Self::COUNT] = [
        Self::Usd,
        Self::Cny,
        Self::Eur,
        Self::Jpy,
        Self::Hkd,
        Self::Gbp,
        Self::Twd,
        Self::Krw,
        Self::Sgd,
        Self::Aud,
        Self::Cad,
    ];

    pub const fn code(self) -> &'static str {
        match self {
            Self::Usd => "USD",
            Self::Cny => "CNY",
            Self::Eur => "EUR",
            Self::Jpy => "JPY",
            Self::Hkd => "HKD",
            Self::Gbp => "GBP",
            Self::Twd => "TWD",
            Self::Krw => "KRW",
            Self::Sgd => "SGD",
            Self::Aud => "AUD",
            Self::Cad => "CAD",
        }
    }

    const fn index(self) -> usize {
        self as usize
    }

    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        match trimmed.to_ascii_lowercase().as_str() {
            "usd" | "$" | "美元" => Some(Self::Usd),
            // `¥` defaults to CNY in Chinese desktop usage; use `日元` or `jpy` for JPY.
            "cny" | "rmb" | "¥" | "￥" | "人民币" | "元" | "块" => Some(Self::Cny),
            "eur" | "€" | "欧元" => Some(Self::Eur),
            "jpy" | "日元" => Some(Self::Jpy),
            "hkd" | "港币" => Some(Self::Hkd),
            "gbp" | "£" | "英镑" => Some(Self::Gbp),
            "twd" | "台币" | "新台币" => Some(Self::Twd),
            "krw" | "韩元" => Some(Self::Krw),
            "sgd" | "新币" | "新加坡元" => Some(Self::Sgd),
            "aud" | "澳元" => Some(Self::Aud),
            "cad" | "加元" => Some(Self::Cad),
            _ => None,
        }
    }

    fn parse_prefix_symbol(raw: &str) -> Option<(Self, &str)> {
        let trimmed = raw.trim();
        for (sym, currency) in [
            ("$", Self::Usd),
            ("¥", Self::Cny),
            ("￥", Self::Cny),
            ("€", Self::Eur),
            ("£", Self::Gbp),
        ] {
            if let Some(rest) = trimmed.strip_prefix(sym) {
                return Some((currency, rest.trim()));
            }
        }
        None
    }
}

const FALLBACK_RATES: [f64; Currency::COUNT] = [
    1.0,    // USD
    7.20,   // CNY
    0.92,   // EUR
    152.0,  // JPY
    7.78,   // HKD
    0.79,   // GBP
    32.5,   // TWD
    1380.0, // KRW
    1.34,   // SGD
    1.53,   // AUD
    1.38,   // CAD
];

#[derive(Debug, Clone)]
pub struct FxRates {
    rates: [f64; Currency::COUNT],
    is_live: bool,
}

impl FxRates {
    pub const fn offline_fallback() -> Self {
        Self {
            rates: FALLBACK_RATES,
            is_live: false,
        }
    }

    pub const fn is_live(&self) -> bool {
        self.is_live
    }

    pub const fn source_label(&self) -> &'static str {
        if self.is_live {
            LABEL_LIVE_CACHE
        } else {
            LABEL_OFFLINE_FALLBACK
        }
    }

    pub fn rate_for(&self, currency: Currency) -> f64 {
        self.rates[currency.index()]
    }

    pub fn convert(&self, amount: f64, from: Currency, to: Currency) -> Option<f64> {
        if !amount.is_finite() {
            return None;
        }
        if from == to {
            return Some(amount);
        }
        let from_rate = self.rate_for(from);
        let to_rate = self.rate_for(to);
        if from_rate <= 0.0 || to_rate <= 0.0 || !from_rate.is_finite() || !to_rate.is_finite() {
            return None;
        }
        let converted = amount / from_rate * to_rate;
        converted.is_finite().then_some(converted)
    }

    pub fn from_json(json: &str) -> Option<Self> {
        let value: serde_json::Value = serde_json::from_str(json).ok()?;
        let rates = parse_rates_value(&value)?;
        Some(Self {
            rates,
            is_live: true,
        })
    }
}

struct FxCacheState {
    cached: Option<(FxRates, SystemTime)>,
    last_attempt: Option<Instant>,
}

impl FxCacheState {
    const fn new() -> Self {
        Self {
            cached: None,
            last_attempt: None,
        }
    }

    fn current_and_needs_refresh(&self) -> (FxRates, bool) {
        let Some((rates, updated_at)) = &self.cached else {
            let can_retry = self
                .last_attempt
                .is_none_or(|t| t.elapsed() >= RETRY_BACKOFF);
            return (FxRates::offline_fallback(), can_retry);
        };
        let is_stale = updated_at
            .elapsed()
            .map_or(true, |elapsed| elapsed >= CACHE_TTL);
        let can_retry = is_stale
            && self
                .last_attempt
                .is_none_or(|t| t.elapsed() >= RETRY_BACKOFF);
        (rates.clone(), can_retry)
    }
}

fn cache() -> &'static RwLock<FxCacheState> {
    static FX_CACHE: OnceLock<RwLock<FxCacheState>> = OnceLock::new();
    FX_CACHE.get_or_init(|| RwLock::new(FxCacheState::new()))
}

static REFRESH_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

fn current_rates_non_blocking() -> FxRates {
    let (rates, needs_refresh) = cache()
        .read()
        .ok()
        .map(|guard| guard.current_and_needs_refresh())
        .unwrap_or_else(|| (FxRates::offline_fallback(), false));

    if needs_refresh {
        spawn_refresh_if_needed();
    }

    rates
}

#[cfg(not(test))]
fn spawn_refresh_if_needed() {
    if REFRESH_IN_FLIGHT
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }

    if let Ok(mut guard) = cache().write() {
        guard.last_attempt = Some(Instant::now());
    }

    let spawned = std::thread::Builder::new()
        .name("nookim-fx-refresh".into())
        .spawn(|| {
            if let Some(rates) = fetch_live_rates()
                && let Ok(mut guard) = cache().write()
            {
                guard.cached = Some((rates, SystemTime::now()));
            }
            REFRESH_IN_FLIGHT.store(false, Ordering::Release);
        });

    if spawned.is_err() {
        REFRESH_IN_FLIGHT.store(false, Ordering::Release);
    }
}

#[cfg(test)]
fn spawn_refresh_if_needed() {
    let _ = (
        FX_API_URL,
        HTTP_TIMEOUT,
        &REFRESH_IN_FLIGHT,
        Ordering::Relaxed,
        fetch_live_rates as fn() -> Option<FxRates>,
    );
}

fn fetch_live_rates() -> Option<FxRates> {
    let config = ureq::Agent::config_builder()
        .timeout_global(Some(HTTP_TIMEOUT))
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::NativeTls)
                .build(),
        )
        .build();
    let agent: ureq::Agent = config.into();
    let body: serde_json::Value = agent
        .get(FX_API_URL)
        .call()
        .ok()?
        .body_mut()
        .read_json()
        .ok()?;
    let rates = parse_rates_value(&body)?;
    Some(FxRates {
        rates,
        is_live: true,
    })
}

fn parse_rates_value(value: &serde_json::Value) -> Option<[f64; Currency::COUNT]> {
    if let Some(result) = value.get("result").and_then(|v| v.as_str())
        && result != "success"
    {
        return None;
    }

    let rates_obj = value.get("rates")?.as_object()?;
    if let Some(usd) = rates_obj.get("USD").and_then(|v| v.as_f64())
        && (!usd.is_finite() || (usd - 1.0).abs() > 1e-3)
    {
        return None;
    }

    let mut table = FALLBACK_RATES;
    let mut updated = 0usize;
    for currency in Currency::ALL {
        if let Some(rate) = rates_obj.get(currency.code()).and_then(|v| v.as_f64())
            && rate.is_finite()
            && rate > 0.0
        {
            table[currency.index()] = rate;
            updated += 1;
        }
    }

    (updated >= 2).then_some(table)
}

pub fn evaluate_fx(input: &str) -> Option<EvalResult> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    for (lhs, rhs) in find_conversion_splits(trimmed) {
        if let Some(res) = try_convert_pair(lhs, rhs) {
            return Some(res);
        }
    }
    None
}

pub fn evaluate_fx_with_rates(input: &str, rates: &FxRates) -> Option<EvalResult> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    for (lhs, rhs) in find_conversion_splits(trimmed) {
        if let Some(res) = try_convert_pair_with_rates(lhs, rhs, rates) {
            return Some(res);
        }
    }
    None
}

pub(crate) fn try_convert_pair(lhs: &str, rhs: &str) -> Option<EvalResult> {
    let (amount, from, to) = parse_fx_pair(lhs, rhs)?;
    let rates = current_rates_non_blocking();
    format_fx_result(amount, from, to, &rates)
}

fn try_convert_pair_with_rates(lhs: &str, rhs: &str, rates: &FxRates) -> Option<EvalResult> {
    let (amount, from, to) = parse_fx_pair(lhs, rhs)?;
    format_fx_result(amount, from, to, rates)
}

fn parse_fx_pair(lhs: &str, rhs: &str) -> Option<(f64, Currency, Currency)> {
    let to = Currency::parse(rhs)?;
    let (amount, from) = parse_amount_and_currency(lhs)?;
    Some((amount, from, to))
}

fn format_fx_result(amount: f64, from: Currency, to: Currency, rates: &FxRates) -> Option<EvalResult> {
    let converted = rates.convert(amount, from, to)?;
    let raw_value = format_fx_amount(converted, to)?;
    let source_formatted = format_number(amount)?;
    let display = format!("{raw_value} {}", to.code());
    let summary = format!(
        "{source_formatted} {} → {} · {}",
        from.code(),
        to.code(),
        rates.source_label()
    );

    Some(EvalResult {
        display,
        raw_value,
        summary,
    })
}

fn format_fx_amount(value: f64, currency: Currency) -> Option<String> {
    if !value.is_finite() {
        return None;
    }
    let formatted = if matches!(currency, Currency::Jpy | Currency::Krw) && value.abs() >= 1.0 {
        format!("{value:.0}")
    } else {
        format!("{value:.2}")
    };
    Some(match formatted.as_str() {
        "-0" => "0".into(),
        "-0.00" => "0.00".into(),
        _ => formatted,
    })
}

fn parse_amount_and_currency(lhs: &str) -> Option<(f64, Currency)> {
    let trimmed = lhs.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Form 1: prefix currency symbol (`$50`, `€ 20`, `£100`, `¥100`, `-$50`)
    if let Some((sign, rest)) = trimmed
        .strip_prefix('-')
        .map(|r| (-1.0, r.trim_start()))
        .or_else(|| trimmed.strip_prefix('+').map(|r| (1.0, r.trim_start())))
    {
        if let Some((currency, num_part)) = Currency::parse_prefix_symbol(rest)
            && let Some(val) = parse_strict_decimal(num_part)
            && val >= 0.0
        {
            return Some((sign * val, currency));
        }
    } else if let Some((currency, num_part)) = Currency::parse_prefix_symbol(trimmed)
        && let Some(val) = parse_strict_decimal(num_part)
    {
        return Some((val, currency));
    }

    // Form 2: `<value> <currency>` (separated by whitespace)
    if let Some((idx, _)) = trimmed.rmatch_indices(char::is_whitespace).next() {
        let num_part = trimmed[..idx].trim();
        let currency_part = trimmed[idx..].trim();
        if !num_part.is_empty()
            && let Some(currency) = Currency::parse(currency_part)
            && let Some(val) = parse_strict_decimal(num_part)
        {
            return Some((val, currency));
        }
    }

    // Form 3: `<value><currency>` (attached, e.g. `100美元`, `500日元`, `50usd`)
    let mut split_at = 0;
    let bytes = trimmed.as_bytes();
    if let Some(&b) = bytes.first()
        && (b == b'+' || b == b'-')
    {
        split_at = 1;
    }
    let mut seen_dot = false;
    while split_at < bytes.len() {
        match bytes[split_at] {
            b'0'..=b'9' => split_at += 1,
            b'.' if !seen_dot => {
                seen_dot = true;
                split_at += 1;
            }
            _ => break,
        }
    }
    if split_at == 0 || split_at >= trimmed.len() {
        return None;
    }

    let num_part = &trimmed[..split_at];
    let currency_part = trimmed[split_at..].trim();
    let val = parse_strict_decimal(num_part)?;
    let currency = Currency::parse(currency_part)?;
    Some((val, currency))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_fallback_fx_conversions_work() {
        let rates = FxRates::offline_fallback();
        assert!(!rates.is_live());

        let r1 = evaluate_fx_with_rates("100 usd to cny", &rates).unwrap();
        assert_eq!(r1.display, "720.00 CNY");
        assert_eq!(r1.raw_value, "720.00");
        assert!(r1.summary.contains(LABEL_OFFLINE_FALLBACK));

        let r2 = evaluate_fx_with_rates("100 usd in rmb", &rates).unwrap();
        assert_eq!(r2.display, "720.00 CNY");

        let r3 = evaluate_fx_with_rates("$50 to cny", &rates).unwrap();
        assert_eq!(r3.display, "360.00 CNY");

        let r4 = evaluate_fx_with_rates("100美元换人民币", &rates).unwrap();
        assert_eq!(r4.display, "720.00 CNY");

        let r5 = evaluate_fx_with_rates("500日元=人民币", &rates).unwrap();
        let expected_cny = 500.0 / 152.0 * 7.20;
        assert_eq!(r5.display, format!("{expected_cny:.2} CNY"));
        assert!(r5.summary.contains("JPY → CNY"));

        let r6 = evaluate_fx_with_rates("20 eur -> cny", &rates).unwrap();
        let expected_eur_cny = 20.0 / 0.92 * 7.20;
        assert_eq!(r6.display, format!("{expected_eur_cny:.2} CNY"));
    }

    #[test]
    fn currency_symbols_and_chinese_aliases_parse() {
        assert_eq!(Currency::parse("$"), Some(Currency::Usd));
        assert_eq!(Currency::parse("美元"), Some(Currency::Usd));
        assert_eq!(Currency::parse("¥"), Some(Currency::Cny));
        assert_eq!(Currency::parse("￥"), Some(Currency::Cny));
        assert_eq!(Currency::parse("人民币"), Some(Currency::Cny));
        assert_eq!(Currency::parse("元"), Some(Currency::Cny));
        assert_eq!(Currency::parse("块"), Some(Currency::Cny));
        assert_eq!(Currency::parse("rmb"), Some(Currency::Cny));
        assert_eq!(Currency::parse("€"), Some(Currency::Eur));
        assert_eq!(Currency::parse("欧元"), Some(Currency::Eur));
        assert_eq!(Currency::parse("£"), Some(Currency::Gbp));
        assert_eq!(Currency::parse("英镑"), Some(Currency::Gbp));
        assert_eq!(Currency::parse("日元"), Some(Currency::Jpy));
        assert_eq!(Currency::parse("港币"), Some(Currency::Hkd));
        assert_eq!(Currency::parse("台币"), Some(Currency::Twd));
        assert_eq!(Currency::parse("新台币"), Some(Currency::Twd));
        assert_eq!(Currency::parse("韩元"), Some(Currency::Krw));
        assert_eq!(Currency::parse("新币"), Some(Currency::Sgd));
        assert_eq!(Currency::parse("新加坡元"), Some(Currency::Sgd));
        assert_eq!(Currency::parse("澳元"), Some(Currency::Aud));
        assert_eq!(Currency::parse("加元"), Some(Currency::Cad));

        let rates = FxRates::offline_fallback();
        assert_eq!(
            evaluate_fx_with_rates("€10 to usd", &rates)
                .unwrap()
                .summary,
            format!("10 EUR → USD · {LABEL_OFFLINE_FALLBACK}")
        );
        assert_eq!(
            evaluate_fx_with_rates("£10 to cny", &rates)
                .unwrap()
                .summary,
            format!("10 GBP → CNY · {LABEL_OFFLINE_FALLBACK}")
        );
        assert_eq!(
            evaluate_fx_with_rates("100元转港币", &rates)
                .unwrap()
                .display,
            format!("{:.2} HKD", 100.0 / 7.20 * 7.78)
        );
        assert_eq!(
            evaluate_fx_with_rates("100块换美元", &rates)
                .unwrap()
                .display,
            format!("{:.2} USD", 100.0 / 7.20)
        );
        assert_eq!(
            evaluate_fx_with_rates("100新台币转新币", &rates)
                .unwrap()
                .display,
            format!("{:.2} SGD", 100.0 / 32.5 * 1.34)
        );
        assert_eq!(
            evaluate_fx_with_rates("1000韩元换澳元", &rates)
                .unwrap()
                .display,
            format!("{:.2} AUD", 1000.0 / 1380.0 * 1.53)
        );
        assert_eq!(
            evaluate_fx_with_rates("10加元换算美元", &rates)
                .unwrap()
                .display,
            format!("{:.2} USD", 10.0 / 1.38)
        );
    }

    #[test]
    fn jpy_and_krw_format_without_fractional_noise() {
        let rates = FxRates::offline_fallback();
        let jpy = evaluate_fx_with_rates("100 usd to jpy", &rates).unwrap();
        assert_eq!(jpy.display, "15200 JPY");
        assert_eq!(jpy.raw_value, "15200");

        let krw = evaluate_fx_with_rates("10 usd to krw", &rates).unwrap();
        assert_eq!(krw.display, "13800 KRW");
        assert_eq!(krw.raw_value, "13800");
    }

    #[test]
    fn live_json_parsing_and_label_work() {
        let json = r#"{
            "result": "success",
            "rates": {
                "USD": 1.0,
                "CNY": 7.12,
                "EUR": 0.90,
                "JPY": 150.0
            }
        }"#;
        let rates = FxRates::from_json(json).unwrap();
        assert!(rates.is_live());
        assert_eq!(rates.source_label(), LABEL_LIVE_CACHE);

        let res = evaluate_fx_with_rates("100 usd to cny", &rates).unwrap();
        assert_eq!(res.display, "712.00 CNY");
        assert!(res.summary.contains(LABEL_LIVE_CACHE));

        let bad_result = r#"{"result": "error", "rates": {"USD": 1, "CNY": 7.12}}"#;
        assert!(FxRates::from_json(bad_result).is_none());

        let wrong_base = r#"{"result": "success", "rates": {"USD": 0.9, "CNY": 7.12}}"#;
        assert!(FxRates::from_json(wrong_base).is_none());
    }

    #[test]
    fn evaluate_fx_returns_immediately_without_network() {
        let res = evaluate_fx("100 usd to cny").unwrap();
        assert_eq!(res.display, "720.00 CNY");
        assert!(res.summary.contains(LABEL_OFFLINE_FALLBACK));
        assert_eq!(evaluate_fx("100 usd to xyz"), None);
        assert_eq!(evaluate_fx("not a currency"), None);
    }
}
