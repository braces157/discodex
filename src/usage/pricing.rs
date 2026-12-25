use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    hash::{DefaultHasher, Hash, Hasher},
    io::{self, Read, Write},
    path::Path,
    sync::LazyLock,
};

use serde::Deserialize;
use serde_json::Value;

use super::{discovery::is_supported_provider_slug, parsers::label, types::TokenUsage};

const BUNDLED_PRICES: &str = include_str!("../model_prices.toml");

/// Changes whenever an update ships different prices, so saved totals are worked out again.
pub fn bundled_prices_id() -> u64 {
    static ID: LazyLock<u64> = LazyLock::new(|| {
        let mut hasher = DefaultHasher::new();
        BUNDLED_PRICES.hash(&mut hasher);
        hasher.finish()
    });
    *ID
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Rate {
    pub(crate) provider: String,
    pub(crate) model: String,
    pub(crate) input_per_million: f64,
    pub(crate) cached_input_per_million: f64,
    #[serde(default)]
    pub(crate) cache_write_per_million: Option<f64>,
    pub(crate) output_per_million: f64,
    #[serde(skip)]
    pub(crate) builtin: bool,
    #[serde(default)]
    pub(crate) cache_write_1h_per_million: Option<f64>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RateFile {
    #[serde(default)]
    pub(crate) rates: Vec<Rate>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Catalog {
    checked_at: String,
    openai_source: String,
    claude_source: String,
    #[serde(default)]
    google_source: Option<String>,
    #[serde(default)]
    deepseek_source: Option<String>,
    rates: Vec<Rate>,
}

pub(crate) struct RateIndex {
    exact: BTreeMap<(String, String), Rate>,
    builtin_by_model: BTreeMap<String, Option<Rate>>,
}

impl RateIndex {
    fn resolve_direct(&self, provider: &str, model: &str) -> Option<&Rate> {
        self.exact
            .get(&(provider.to_owned(), model.to_owned()))
            .or_else(|| self.builtin_by_model.get(model).and_then(Option::as_ref))
    }

    pub(crate) fn resolve(&self, provider: &str, model: &str) -> Option<&Rate> {
        if let Some(rate) = self.resolve_direct(provider, model) {
            return Some(rate);
        }
        let lower = model.to_ascii_lowercase();
        let mut candidates = Vec::with_capacity(6);
        let mut push_candidate = |candidate: &str| {
            if !candidate.is_empty()
                && candidate != model
                && !candidates
                    .iter()
                    .any(|existing: &String| existing == candidate)
            {
                candidates.push(candidate.to_owned());
            }
        };

        push_candidate(&lower);
        if let Some(base) = strip_effort_suffix(&lower) {
            push_candidate(base);
        }
        let stripped_ns = lower
            .rsplit_once('/')
            .map(|(_, tail)| tail)
            .unwrap_or(&lower);
        // Databricks lists the models it serves as `system.ai.<model>`.
        let stripped_ns = stripped_ns
            .strip_prefix("system.ai.")
            .unwrap_or(stripped_ns);
        push_candidate(stripped_ns);
        let stripped_route = strip_routing_suffixes(stripped_ns);
        push_candidate(stripped_route);
        if let Some(base) = strip_effort_suffix(stripped_route) {
            push_candidate(base);
        }

        for candidate in &candidates {
            if let Some(rate) = self.resolve_direct(provider, candidate) {
                return Some(rate);
            }
        }
        None
    }
}

fn strip_routing_suffixes(mut model: &str) -> &str {
    loop {
        if let Some(base) = model
            .strip_suffix(":free")
            .or_else(|| model.strip_suffix("-free"))
            .or_else(|| model.strip_suffix("-sg"))
        {
            model = base;
        } else {
            return model;
        }
    }
}

fn strip_effort_suffix(model: &str) -> Option<&str> {
    const SUFFIXES: &[&str] = &[
        "-minimal",
        "-low",
        "-medium",
        "-high",
        "-xhigh",
        "-max",
        "-thinking",
    ];
    SUFFIXES
        .iter()
        .find_map(|suffix| model.strip_suffix(suffix))
}

pub fn ensure_rates_file(path: &Path) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut file = match File::options().write(true).create_new(true).open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Ok(()),
        Err(error) => return Err(error),
    };
    file.write_all(b"# Optional overrides for bundled standard API base rates, USD per million tokens.\n# Built-in official prices were checked 2026-11-19. Unknown exact model IDs stay unpriced.\n# Sources: https://developers.openai.com/api/docs/pricing\n# https://platform.claude.com/docs/en/about-claude/pricing\n# https://ai.google.dev/gemini-api/docs/pricing\n# https://api-docs.deepseek.com/quick_start/pricing\n# https://docs.z.ai/guides/overview/pricing\n# Estimates are not subscription bills. Context, speed, time-of-day, region and unrecorded write premiums are excluded.\n# Supported providers: codex, claude-code, antigravity, deepseek-harness, gemini-cli,\n# qwen-code, opencode, kilo-code, factory-droid, copilot-cli, junie, cline, roo-code, zed, crush, aider, t3-code, zcode.\n# Model must match the displayed ID.\n# Cached input and cache writes are subsets of inclusive input.\n# A custom cache-write rate is an effective price and overrides automatic TTL pricing.\n# Uncomment and replace each placeholder with a finite nonnegative number.\n# [[rates]]\n# provider = \"codex\"\n# model = \"exact-model-id\"\n# input_per_million = YOUR_RATE\n# cached_input_per_million = YOUR_RATE\n# output_per_million = YOUR_RATE\n# cache_write_per_million = YOUR_RATE # required for nonzero writes\n")
}

pub(crate) fn load_rates(path: &Path, warnings: &mut BTreeSet<String>) -> (String, RateIndex) {
    let catalog: Catalog =
        toml::from_str(BUNDLED_PRICES).expect("bundled official model prices must be valid TOML");
    debug_assert_eq!(catalog.checked_at, "2026-11-19");
    debug_assert!(
        catalog
            .openai_source
            .starts_with("https://developers.openai.com/")
    );
    debug_assert!(
        catalog
            .claude_source
            .starts_with("https://platform.claude.com/")
    );
    debug_assert!(
        catalog
            .google_source
            .as_deref()
            .is_some_and(|s| s.starts_with("https://ai.google.dev/"))
    );
    debug_assert!(
        catalog
            .deepseek_source
            .as_deref()
            .is_some_and(|s| s.starts_with("https://api-docs.deepseek.com/"))
    );
    let mut exact = BTreeMap::new();
    let mut builtin_by_model: BTreeMap<String, Option<Rate>> = BTreeMap::new();
    for mut rate in catalog.rates {
        rate.builtin = true;
        builtin_by_model
            .entry(rate.model.clone())
            .and_modify(|slot| *slot = None)
            .or_insert_with(|| Some(rate.clone()));
        exact.insert((rate.provider.clone(), rate.model.clone()), rate);
    }
    exact.extend(load_custom_rates(path, warnings));
    (
        catalog.checked_at,
        RateIndex {
            exact,
            builtin_by_model,
        },
    )
}

fn load_custom_rates(
    path: &Path,
    warnings: &mut BTreeSet<String>,
) -> BTreeMap<(String, String), Rate> {
    let mut rates = BTreeMap::new();
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return rates,
        Err(_) => {
            warnings
                .insert("Custom rates could not be read. Bundled rates remain in use.".to_owned());
            return rates;
        }
    };
    let mut text = String::new();
    if file.take(65_537).read_to_string(&mut text).is_err() || text.len() > 65_536 {
        warnings.insert(
            "Custom rates exceed 64 KiB or are unreadable. Bundled rates remain in use.".to_owned(),
        );
        return rates;
    }
    let parsed = match toml::from_str::<RateFile>(&text) {
        Ok(parsed) => parsed,
        Err(_) => {
            warnings
                .insert("Custom rates TOML is invalid. Bundled rates remain in use.".to_owned());
            return rates;
        }
    };
    let mut duplicates = BTreeSet::new();
    for rate in parsed.rates {
        let valid = [
            rate.input_per_million,
            rate.cached_input_per_million,
            rate.output_per_million,
        ]
        .into_iter()
        .chain(rate.cache_write_per_million)
        .chain(rate.cache_write_1h_per_million)
        .all(|n| n.is_finite() && n >= 0.0);
        if !valid
            || !is_supported_provider_slug(&rate.provider)
            || label(&Value::String(rate.model.clone()), 128).is_empty()
        {
            warnings.insert("Invalid custom rates were ignored. Rates must use exact supported provider/model IDs and finite nonnegative prices.".to_owned());
            continue;
        }
        let key = (rate.provider.clone(), rate.model.clone());
        if rates.insert(key.clone(), rate).is_some() {
            duplicates.insert(key);
        }
    }
    for key in duplicates {
        rates.remove(&key);
        warnings.insert(
            "Duplicate provider/model rates were ignored to avoid ambiguous estimates.".to_owned(),
        );
    }
    rates
}

pub(crate) fn estimate_usage(
    provider: &str,
    usage: TokenUsage,
    write_1h: Option<u64>,
    rate: &Rate,
    warnings: &mut BTreeSet<String>,
) -> Option<f64> {
    let input = usage.input_tokens?;
    let cached = usage.cached_input_tokens?;
    let output = usage.output_tokens?;
    let written = match usage.cache_write_tokens {
        Some(written) => written,
        None if provider == "codex" => {
            if !rate.builtin
                || rate
                    .cache_write_per_million
                    .is_some_and(|price| price > rate.input_per_million)
            {
                warnings.insert("Codex cache-write counts are missing. Base-rate approximation excludes unrecorded write premiums, long-context, speed/service-tier and region premiums.".to_owned());
            }
            0
        }
        None if provider == "claude-code" => return None,
        None => {
            if rate
                .cache_write_per_million
                .is_some_and(|price| price > rate.input_per_million)
            {
                warnings.insert(format!("{provider} cache-write counts are missing. Base-rate approximation excludes unrecorded write premiums, long-context, speed/service-tier and region premiums."));
            }
            0
        }
    };
    let uncached = input.checked_sub(cached)?.checked_sub(written)?;
    let write_cost = if written == 0 {
        0.0
    } else {
        let default_price = rate.cache_write_per_million?;
        if rate.builtin && rate.provider == "claude-code" {
            if let Some(hours) = write_1h.filter(|hours| *hours <= written) {
                (written - hours) as f64 * default_price
                    + hours as f64 * rate.cache_write_1h_per_million?
            } else {
                warnings.insert("Claude cache-write lifetimes are missing or incomplete. Base-rate approximation uses 5-minute writes and excludes additional long-write, context, speed and region premiums.".to_owned());
                written as f64 * default_price
            }
        } else {
            if rate.builtin && rate.provider == "codex" && default_price > rate.input_per_million {
                warnings.insert("OpenAI cache writes use the default 30-minute API base rate. Longer write lifetimes, long-context, speed/service-tier and region premiums are excluded.".to_owned());
            }
            written as f64 * default_price
        }
    };
    let cost = (uncached as f64 * rate.input_per_million
        + cached as f64 * rate.cached_input_per_million
        + write_cost
        + output as f64 * rate.output_per_million)
        / 1_000_000.0;
    cost.is_finite().then_some(cost)
}

pub(crate) fn estimate_cache_savings(usage: TokenUsage, rate: &Rate) -> Option<f64> {
    let cached = usage.cached_input_tokens?;
    let diff = (rate.input_per_million - rate.cached_input_per_million).max(0.0);
    let saved = cached as f64 * diff / 1_000_000.0;
    saved.is_finite().then_some(saved)
}
