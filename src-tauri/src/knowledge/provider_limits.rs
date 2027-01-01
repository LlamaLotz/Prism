//! Keeps Prism inside a provider's limits.
//!
//! A short limit (per minute or second) is waited out and the request is sent
//! again. The wait is shared by every request to the same address, key and
//! model, and a stated per-minute allowance paces the requests that follow.
//! Daily and credit limits fail at once. Nothing here ever changes the key,
//! the address or the model.
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use reqwest::header::HeaderMap;
use reqwest::StatusCode;

/// What a failed response means for sending the request again.
#[derive(Debug, PartialEq)]
pub(crate) enum Fault {
    /// A limit that passes by itself.
    Short { wait: Option<Duration>, per_minute: Option<u32> },
    /// A daily allowance: nothing to gain from asking again today.
    Daily { resets: Option<Duration> },
    /// Credit or billing.
    Credit,
    /// The provider's own trouble.
    Temporary { wait: Option<Duration> },
    Other,
}

const DAILY: [&str; 7] = [
    "perday",
    "per_day",
    "requests per day",
    "tokens per day",
    "free-models-per-day",
    "daily limit",
    "daily quota",
];
/// Not "billing" or "quota" alone: Google's per-minute message has both.
const CREDIT: [&str; 7] = [
    "insufficient_quota",
    "billing_hard_limit",
    "billing_not_active",
    "credit balance",
    "insufficient credits",
    "insufficient_credits",
    "requires more credits",
];

pub(crate) fn classify(status: u16, headers: &HeaderMap, body: &str, now: SystemTime) -> Fault {
    let lower = body.to_ascii_lowercase();
    let has = |markers: &[&str]| markers.iter().any(|marker| lower.contains(marker));
    if status == 402 || (matches!(status, 400 | 403 | 429) && has(&CREDIT)) {
        return Fault::Credit;
    }
    // One request above the whole allowance fails the same after any wait.
    if status == 429 && lower.contains("request too large") {
        return Fault::Other;
    }
    let exhausted = lower.contains("resource_exhausted");
    if status == 429 || (exhausted && status >= 400) {
        if has(&DAILY) {
            // Google states a short retry delay for daily limits too.
            let resets = stated_wait(headers, body, now).filter(|wait| wait.as_secs() >= 300);
            return Fault::Daily { resets };
        }
        return Fault::Short {
            wait: stated_wait(headers, body, now),
            per_minute: per_minute(body),
        };
    }
    if matches!(status, 500 | 502 | 503 | 504 | 529) {
        return Fault::Temporary { wait: stated_wait(headers, body, now) };
    }
    Fault::Other
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name)?.to_str().ok().map(str::trim)
}

fn seconds(value: f64) -> Option<Duration> {
    (value.is_finite() && value > 0.0 && value < 1e7).then(|| Duration::from_secs_f64(value))
}

/// `53s`, `6m0s`, `200ms`, `1h2m`, `1.5 seconds`, `2 minutes`.
fn duration_text(text: &str) -> Option<Duration> {
    let mut total = 0.0;
    let mut rest = text.trim_start();
    let mut any = false;
    loop {
        let digits = rest
            .find(|c: char| !(c.is_ascii_digit() || c == '.'))
            .unwrap_or(rest.len());
        let Ok(number) = rest[..digits].trim_end_matches('.').parse::<f64>() else { break };
        let after = rest[digits..].trim_start();
        let unit_length = after
            .find(|c: char| !c.is_ascii_alphabetic())
            .unwrap_or(after.len());
        let scale = match &after[..unit_length] {
            "ms" | "milliseconds" => 0.001,
            "s" | "sec" | "secs" | "second" | "seconds" => 1.0,
            "m" | "min" | "mins" | "minute" | "minutes" => 60.0,
            "h" | "hour" | "hours" => 3600.0,
            _ => break,
        };
        total += number * scale;
        any = true;
        rest = &after[unit_length..];
    }
    any.then(|| seconds(total)).flatten()
}

fn until(at: chrono::DateTime<chrono::FixedOffset>, now: SystemTime) -> Option<Duration> {
    SystemTime::from(at).duration_since(now).ok()
}

/// How long the provider asks to be left alone.
fn stated_wait(headers: &HeaderMap, body: &str, now: SystemTime) -> Option<Duration> {
    if let Some(value) = header(headers, "retry-after") {
        let wait = match value.parse::<f64>() {
            Ok(number) => seconds(number),
            Err(_) => chrono::DateTime::parse_from_rfc2822(value)
                .ok()
                .and_then(|at| until(at, now)),
        };
        if wait.is_some() {
            return wait;
        }
    }
    if let Some(wait) = header(headers, "retry-after-ms")
        .and_then(|value| value.parse::<f64>().ok())
        .and_then(|ms| seconds(ms / 1000.0))
    {
        return Some(wait);
    }
    let json: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    if let Some(wait) = json["error"]["details"]
        .as_array()
        .into_iter()
        .flatten()
        .find_map(|detail| detail["retryDelay"].as_str().and_then(duration_text))
    {
        return Some(wait);
    }
    let lower = body.to_ascii_lowercase();
    for phrase in ["retry in ", "try again in ", "retry after "] {
        if let Some(at) = lower.find(phrase) {
            if let Some(wait) = duration_text(&lower[at + phrase.len()..]) {
                return Some(wait);
            }
        }
    }
    reset_wait(headers, now)
}

/// Reset headers, only for the allowance that says it has nothing left.
fn reset_wait(headers: &HeaderMap, now: SystemTime) -> Option<Duration> {
    let empty = |name: &str| header(headers, name) == Some("0");
    let mut waits = Vec::new();
    for kind in ["requests", "tokens"] {
        if empty(&format!("x-ratelimit-remaining-{kind}")) {
            waits.extend(header(headers, &format!("x-ratelimit-reset-{kind}")).and_then(duration_text));
        }
    }
    for kind in ["requests", "tokens", "input-tokens", "output-tokens"] {
        if empty(&format!("anthropic-ratelimit-{kind}-remaining")) {
            waits.extend(
                header(headers, &format!("anthropic-ratelimit-{kind}-reset"))
                    .and_then(|value| chrono::DateTime::parse_from_rfc3339(value).ok())
                    .and_then(|at| until(at, now)),
            );
        }
    }
    // OpenRouter: milliseconds since 1970.
    if empty("x-ratelimit-remaining") {
        waits.extend(
            header(headers, "x-ratelimit-reset")
                .and_then(|value| value.parse::<u64>().ok())
                .filter(|ms| *ms > 1_000_000_000_000)
                .and_then(|ms| {
                    (SystemTime::UNIX_EPOCH + Duration::from_millis(ms)).duration_since(now).ok()
                }),
        );
    }
    waits.into_iter().max()
}

/// The stated allowance of requests per minute.
fn per_minute(body: &str) -> Option<u32> {
    let json: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    let google = json["error"]["details"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|detail| detail["violations"].as_array().into_iter().flatten())
        .filter(|violation| {
            let id = violation["quotaId"].as_str().unwrap_or("");
            id.contains("PerMinute") && id.contains("Requests")
        })
        .filter_map(|violation| violation["quotaValue"].as_str()?.parse().ok())
        .min();
    // OpenAI: "... on requests per min (RPM): Limit 3, Used 3, ..."
    google
        .or_else(|| {
            let lower = body.to_ascii_lowercase();
            let rest = &lower[lower.find("requests per min")?..];
            let rest = &rest[rest.find("limit ")? + 6..];
            rest[..rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len())].parse().ok()
        })
        .filter(|limit| *limit > 0)
}

/// A reply that stopped at the output limit is not a complete one.
pub(crate) const CUT_OFF: &str = "The answer was cut off at the model's output limit. Ask for less (a shorter answer or fewer items), or choose a model with a longer answer limit.";
const TOO_LARGE: &str = "This request is too large for this model";

/// Whether no amount of waiting lets this request through. The inner value is
/// the allowance in tokens, when the provider states one. `size` is the rough
/// size of the request in tokens.
fn too_large(status: u16, body: &str, size: u32) -> Option<Option<u64>> {
    if !matches!(status, 400 | 413 | 422 | 429) {
        return None;
    }
    let lower = body.to_ascii_lowercase();
    // The number that follows `marker`.
    let after = |marker: &str| -> Option<u64> {
        let rest = &lower[lower.find(marker)? + marker.len()..];
        rest[..rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len())].parse().ok()
    };
    let says = |marker: &str| lower.contains(marker);
    if says("request too large") {
        return Some(after("limit "));
    }
    if status != 429
        && (status == 413
            || says("context_length_exceeded")
            || says("maximum context length")
            || says("prompt is too long")
            || says("exceeds the available context size")
            || (says("input token count") && says("exceeds")))
    {
        return Some(
            after("maximum context length is ")
                .or_else(|| after("tokens > "))
                .or_else(|| after("tokens allowed (")),
        );
    }
    // Google: more than a whole minute's allowance of input tokens.
    let json: serde_json::Value = serde_json::from_str(body).ok()?;
    json["error"]["details"]
        .as_array()?
        .iter()
        .flat_map(|detail| detail["violations"].as_array().into_iter().flatten())
        .filter(|violation| {
            let id = violation["quotaId"].as_str().unwrap_or("");
            id.contains("PerMinute") && id.contains("Token")
        })
        .filter_map(|violation| violation["quotaValue"].as_str()?.parse::<u64>().ok())
        .find(|allowance| *allowance > 0 && *allowance < u64::from(size))
        .map(Some)
}

fn too_large_error(limit: Option<u64>) -> String {
    let limit = limit.map_or_else(String::new, |tokens| format!(" (its limit is {tokens} tokens)"));
    format!("{TOO_LARGE}{limit}. Use fewer sources, or choose a model with more room.")
}

pub(crate) fn is_too_large(error: &str) -> bool {
    error.starts_with(TOO_LARGE)
}

pub(crate) fn too_large_limit(error: &str) -> Option<u64> {
    let rest = error.split_once("its limit is ")?.1;
    rest.split_once(' ')?.0.parse().ok()
}

/// The next source budget in characters after a request did not fit: half, or
/// less when the stated allowance asks for it (two characters a token leaves
/// room for the rest of the request).
pub(crate) fn smaller_budget(current: usize, limit_tokens: Option<u64>) -> usize {
    let stated = limit_tokens.map_or(usize::MAX, |tokens| tokens.saturating_mul(2) as usize);
    (current / 2).min(stated).max(1000)
}

/// The output allowance to ask for after a provider refused `asked` as too
/// high: its stated maximum, else 4096.
pub(crate) fn lower_allowance(error_body: &str, asked: u32) -> Option<u32> {
    let lower = error_body.to_ascii_lowercase();
    let about_output = ["max_tokens", "maxoutputtokens", "max_completion_tokens", "max output tokens"]
        .iter()
        .any(|name| lower.contains(name));
    let refused = ["maximum", "at most", "supported range", "too large", "exceed"]
        .iter()
        .any(|word| lower.contains(word));
    if !about_output || !refused {
        return None;
    }
    let number = |marker: &str| -> Option<u32> {
        let rest = &lower[lower.find(marker)? + marker.len()..];
        rest[..rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len())].parse().ok()
    };
    // Anthropic: "16384 > 8192"; Google: "to 8193 (exclusive)".
    let stated = number("at most ")
        .or_else(|| (!lower.contains("context limit")).then(|| number("> ")).flatten())
        .or_else(|| number("(inclusive) to ").map(|end| end.saturating_sub(1)));
    let next = stated.filter(|max| *max > 0).unwrap_or(4096);
    (next < asked).then_some(next)
}

/// Whether trying this model call again later in the same run is pointless:
/// the waiting has been done, or the allowance is gone.
pub(crate) fn is_final(error: &str) -> bool {
    ["limit is used up", "limit is still in force", "daily free limit reached"]
        .iter()
        .any(|phrase| error.contains(phrase))
}

fn about(wait: Duration) -> String {
    match wait.as_secs_f64().ceil() as u64 {
        s if s < 120 => format!("{} s", s.max(1)),
        s if s < 5400 => format!("{} min", (s + 30) / 60),
        s => format!("{} h", s.div_ceil(3600)),
    }
}

fn whose(provider: &str) -> String {
    match provider {
        "" => "the provider's".into(),
        name => format!("{name}'s"),
    }
}

fn capitalised(text: String) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| first.to_uppercase().chain(chars).collect())
}

/// The provider's name as people know it, or empty.
pub(crate) fn display_name(provider: &str) -> &'static str {
    match provider.trim().to_ascii_lowercase().as_str() {
        "google" => "Google",
        "openrouter" => "OpenRouter",
        "anthropic" => "Anthropic",
        "openai" => "OpenAI",
        "kilo" | "kilocode" => "Kilo",
        "groq" => "Groq",
        "mistral" => "Mistral",
        "deepseek" => "DeepSeek",
        _ => "",
    }
}

fn daily_error(provider: &str, resets: Option<Duration>) -> String {
    let when = match resets {
        Some(wait) => format!("it resets in about {}", about(wait)),
        None if provider == "Google" => "it resets at midnight Pacific time".into(),
        None => "try again tomorrow".into(),
    };
    format!(
        "RATE_LIMITED: {} daily limit is used up (429). Retrying now cannot help; {when}.",
        capitalised(whose(provider))
    )
}

fn credit_error(provider: &str, status: u16) -> String {
    format!(
        "RATE_LIMITED: {} credit or billing limit is used up ({status}). Add credit or check billing with the provider, then retry.",
        capitalised(whose(provider))
    )
}

fn still_limited_error(provider: &str, wait: Duration) -> String {
    format!(
        "RATE_LIMITED: {} request limit is still in force (429). Prism waited as long as it could; try again in {}.",
        capitalised(whose(provider)),
        about(wait)
    )
}

/// Between none and a quarter on top, so that waiting requests spread out.
fn jitter(wait: Duration) -> Duration {
    let random = uuid::Uuid::new_v4().as_bytes()[0];
    wait + wait.mul_f64(f64::from(random) / 1020.0)
}

#[derive(Clone, Copy)]
pub(crate) struct Timing {
    /// The span a per-minute allowance is counted over.
    pub window: Duration,
    /// First wait for a limit that states none; doubles each time.
    pub limit_backoff: Duration,
    /// First wait for a temporary fault; doubles each time.
    pub fault_backoff: Duration,
    /// Most added to a stated wait, against clocks that differ.
    pub margin: Duration,
}

const TIMING: Timing = Timing {
    window: Duration::from_secs(60),
    limit_backoff: Duration::from_secs(2),
    fault_backoff: Duration::from_secs(1),
    margin: Duration::from_secs(1),
};
const INTERACTIVE_BUDGET: Duration = Duration::from_secs(120);
const JOB_BUDGET: Duration = Duration::from_secs(600);
const MAX_FAULT_RETRIES: u32 = 3;
const MAX_LIMIT_RETRIES: u32 = 20;
const POLL: Duration = Duration::from_millis(100);
/// Waits this long give the job slot back meanwhile.
const YIELD_SLOT_FROM: Duration = Duration::from_secs(2);

#[derive(Default)]
struct Gate {
    blocked_until: Option<Instant>,
    per_minute: Option<u32>,
    sent: VecDeque<Instant>,
    strikes: u32,
    interactive_waiting: usize,
}

impl Gate {
    /// When the next request may go.
    fn ready_at(&mut self, now: Instant, window: Duration) -> Instant {
        while self.sent.front().is_some_and(|at| now.duration_since(*at) >= window) {
            self.sent.pop_front();
        }
        let mut ready = self.blocked_until.filter(|at| *at > now).unwrap_or(now);
        if let Some(limit) = self.per_minute.map(|limit| limit as usize) {
            if self.sent.len() >= limit {
                ready = ready.max(self.sent[self.sent.len() - limit] + window);
            }
        }
        ready
    }
}

pub(crate) struct Limiter {
    gates: Mutex<HashMap<String, Gate>>,
    timing: Timing,
}

impl Limiter {
    pub fn new(timing: Timing) -> Self {
        Self { gates: Mutex::default(), timing }
    }

    /// Short waits, for tests.
    #[cfg(test)]
    pub fn quick() -> Self {
        let ms = Duration::from_millis;
        Self::new(Timing {
            window: ms(600),
            limit_backoff: ms(40),
            fault_backoff: ms(20),
            margin: ms(20),
        })
    }

    pub fn global() -> &'static Limiter {
        static LIMITER: OnceLock<Limiter> = OnceLock::new();
        LIMITER.get_or_init(|| Limiter::new(TIMING))
    }

    fn gates(&self) -> MutexGuard<'_, HashMap<String, Gate>> {
        self.gates.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// One gate per address, key and model. Only a hash of them is kept.
pub(crate) fn gate_key(address: &str, key: &str, model: &str) -> String {
    super::blocks::hash(&format!("{}\0{key}\0{model}", address.trim_end_matches('/')))
}

/// Time spent waiting for a provider, which request deadlines do not count.
#[derive(Clone, Default)]
pub(crate) struct WaitClock(Arc<Mutex<(Duration, Option<Instant>)>>);

struct Paused<'a>(&'a WaitClock);

impl WaitClock {
    fn state(&self) -> MutexGuard<'_, (Duration, Option<Instant>)> {
        self.0.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn pause(&self) -> Paused<'_> {
        self.state().1 = Some(Instant::now());
        Paused(self)
    }

    pub fn paused(&self) -> Duration {
        let (total, since) = *self.state();
        total + since.map_or(Duration::ZERO, |since| since.elapsed())
    }
}

impl Drop for Paused<'_> {
    fn drop(&mut self) {
        let mut state = self.0.state();
        if let Some(since) = state.1.take() {
            state.0 += since.elapsed();
        }
    }
}

/// `None` when `future` used up `limit`, not counting waits on the clock.
pub(crate) async fn within<T>(
    limit: Duration,
    clock: &WaitClock,
    future: impl std::future::Future<Output = T>,
) -> Option<T> {
    let started = Instant::now();
    let before = clock.paused();
    let mut future = std::pin::pin!(future);
    loop {
        let used = started.elapsed().saturating_sub(clock.paused() - before);
        let left = limit.checked_sub(used).filter(|left| !left.is_zero())?;
        tokio::select! {
            biased;
            result = &mut future => return Some(result),
            _ = tokio::time::sleep(left.min(POLL)) => {}
        }
    }
}

struct Queued<'a> {
    limiter: &'a Limiter,
    key: &'a str,
}

impl<'a> Queued<'a> {
    fn new(limiter: &'a Limiter, key: &'a str) -> Self {
        limiter.gates().entry(key.to_string()).or_default().interactive_waiting += 1;
        Self { limiter, key }
    }
}

impl Drop for Queued<'_> {
    fn drop(&mut self) {
        if let Some(gate) = self.limiter.gates().get_mut(self.key) {
            gate.interactive_waiting = gate.interactive_waiting.saturating_sub(1);
        }
    }
}

pub(crate) enum Reply {
    Ok(reqwest::Response),
    /// `retry_after` is the `Retry-After` header, in seconds.
    Failed { status: StatusCode, body: String, retry_after: Option<u64> },
}

/// Tells the user what is awaited; `None` when the waiting is over.
pub(crate) type Report<'a> = dyn Fn(Option<&str>) + 'a;

/// The waiting and retrying of one model call.
pub(crate) struct Call<'a> {
    limiter: &'a Limiter,
    key: String,
    provider: &'a str,
    interactive: bool,
    budget: Duration,
    waited: Duration,
    faults: u32,
    limits: u32,
    size: u32,
    clock: &'a WaitClock,
    report: &'a Report<'a>,
}

impl<'a> Call<'a> {
    pub fn new(
        limiter: &'a Limiter,
        key: String,
        provider: &'a str,
        interactive: bool,
        clock: &'a WaitClock,
        report: &'a Report<'a>,
    ) -> Self {
        Self {
            limiter,
            key,
            provider,
            interactive,
            budget: if interactive { INTERACTIVE_BUDGET } else { JOB_BUDGET },
            waited: Duration::ZERO,
            faults: 0,
            limits: 0,
            size: 0,
            clock,
            report,
        }
    }

    /// The rough size of the request in tokens.
    pub fn set_size(&mut self, tokens: u32) {
        self.size = tokens;
    }

    #[cfg(test)]
    pub fn with_budget(mut self, budget: Duration) -> Self {
        self.budget = budget;
        self
    }

    /// Waits until the gate lets this request go, and counts it as sent.
    async fn turn(&mut self) -> Result<Instant, String> {
        let window = self.limiter.timing.window;
        let mut started: Option<Instant> = None;
        let mut queued = None;
        let mut paused = None;
        let mut slot: Option<super::jobs::LeftSlot> = None;
        let mut shown = 0;
        let sent = loop {
            super::jobs::checkpoint()?;
            let now = Instant::now();
            let (ready, held) = {
                let mut gates = self.limiter.gates();
                let gate = gates.entry(self.key.clone()).or_default();
                let ready = gate.ready_at(now, window);
                let held = !self.interactive && gate.interactive_waiting > 0;
                // A job takes its slot back before it counts as sent.
                if ready <= now && !held && slot.is_none() {
                    gate.sent.push_back(now);
                    break now;
                }
                (ready, held)
            };
            if ready <= now && !held {
                if let Some(slot) = slot.take() {
                    slot.retake().await?;
                }
                continue;
            }
            let since = *started.get_or_insert(now);
            let wait = ready.saturating_duration_since(now);
            let spent = self.waited + now.duration_since(since);
            if spent + wait > self.budget {
                return Err(still_limited_error(self.provider, wait.max(Duration::from_secs(1))));
            }
            if self.interactive && queued.is_none() {
                queued = Some(Queued::new(self.limiter, &self.key));
            }
            paused.get_or_insert_with(|| self.clock.pause());
            if slot.is_none() && wait >= YIELD_SLOT_FROM {
                slot = super::jobs::leave_slot()?;
            }
            let left = wait.as_secs_f64().ceil() as u64;
            if !held && left > 0 && left != shown {
                shown = left;
                (self.report)(Some(&format!(
                    "Waiting for {} limit, {}",
                    whose(self.provider),
                    about(wait)
                )));
            }
            tokio::time::sleep(wait.clamp(Duration::from_millis(5), POLL)).await;
        };
        drop(queued);
        drop(paused);
        if let Some(since) = started {
            self.waited += since.elapsed();
            if shown > 0 {
                (self.report)(None);
            }
        }
        Ok(sent)
    }

    fn limited(&mut self, sent: Instant, wait: Option<Duration>, per_minute: Option<u32>) {
        let timing = self.limiter.timing;
        let mut gates = self.limiter.gates();
        let gate = gates.entry(self.key.clone()).or_default();
        // The refused request does not count towards the allowance.
        if let Some(at) = gate.sent.iter().rposition(|at| *at == sent) {
            gate.sent.remove(at);
        }
        gate.per_minute = per_minute.or(gate.per_minute);
        let wait = match wait {
            Some(wait) => wait + wait.mul_f64(0.1).min(timing.margin),
            None => {
                // Refusals of requests sent before the block count once.
                if gate.blocked_until.is_none_or(|until| sent >= until) {
                    gate.strikes += 1;
                }
                let doubled = timing.limit_backoff * (1 << gate.strikes.saturating_sub(1).min(5));
                jitter(doubled)
            }
        };
        let until = Instant::now() + wait;
        gate.blocked_until = Some(gate.blocked_until.map_or(until, |old| old.max(until)));
    }

    /// After a temporary fault: waits and says whether to send again.
    pub async fn retry_fault(&mut self, stated: Option<Duration>) -> Result<bool, String> {
        if self.faults >= MAX_FAULT_RETRIES {
            return Ok(false);
        }
        let wait = stated.unwrap_or_else(|| jitter(self.limiter.timing.fault_backoff * (1 << self.faults)));
        if self.waited + wait > self.budget {
            return Ok(false);
        }
        self.faults += 1;
        let paused = self.clock.pause();
        let started = Instant::now();
        let mut slot = None;
        if wait >= YIELD_SLOT_FROM {
            slot = super::jobs::leave_slot()?;
        }
        let name = if self.provider.is_empty() { "the provider" } else { self.provider };
        let mut shown = 0;
        while let Some(left) = wait.checked_sub(started.elapsed()).filter(|left| !left.is_zero()) {
            super::jobs::checkpoint()?;
            let whole = left.as_secs_f64().ceil() as u64;
            if whole != shown {
                shown = whole;
                (self.report)(Some(&capitalised(format!(
                    "{name} is busy, retrying in {}",
                    about(left)
                ))));
            }
            tokio::time::sleep(left.min(POLL)).await;
        }
        if let Some(slot) = slot {
            slot.retake().await?;
        }
        drop(paused);
        self.waited += started.elapsed();
        (self.report)(None);
        Ok(true)
    }

    /// Sends a request, waiting out short limits and temporary faults. Other
    /// refusals come back as `Failed`, as do those `leave` claims.
    pub async fn send(
        &mut self,
        build: impl Fn() -> reqwest::RequestBuilder,
        leave: impl Fn(u16) -> bool,
    ) -> Result<Reply, String> {
        loop {
            let sent = self.turn().await?;
            let mut future = std::pin::pin!(build().send());
            let response = loop {
                tokio::select! {
                    result = &mut future => break result,
                    _ = tokio::time::sleep(POLL) => super::jobs::checkpoint()?,
                }
            };
            let response = match response {
                Ok(response) => response,
                Err(error) => {
                    // A connection that broke off, not one that never opened.
                    let lost = !error.is_timeout() && !error.is_connect() && !error.is_builder();
                    if lost && self.retry_fault(None).await? {
                        continue;
                    }
                    return Err(super::models::reqwest_error(&error));
                }
            };
            let status = response.status();
            if status.is_success() {
                if let Some(gate) = self.limiter.gates().get_mut(&self.key) {
                    gate.strikes = 0;
                }
                return Ok(Reply::Ok(response));
            }
            let headers = response.headers().clone();
            let retry_after = super::models::parse_retry_after_secs(&headers);
            let body = tokio::time::timeout(Duration::from_secs(10), response.text())
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default();
            if leave(status.as_u16()) {
                return Ok(Reply::Failed { status, body, retry_after });
            }
            if let Some(limit) = too_large(status.as_u16(), &body, self.size) {
                return Err(too_large_error(limit));
            }
            match classify(status.as_u16(), &headers, &body, SystemTime::now()) {
                Fault::Daily { resets } => return Err(daily_error(self.provider, resets)),
                Fault::Credit => return Err(credit_error(self.provider, status.as_u16())),
                Fault::Short { wait, per_minute } => {
                    self.limited(sent, wait, per_minute);
                    self.limits += 1;
                    if self.limits > MAX_LIMIT_RETRIES {
                        return Err(still_limited_error(self.provider, wait.unwrap_or(Duration::from_secs(60))));
                    }
                }
                Fault::Temporary { wait } => {
                    if !self.retry_fault(wait).await? {
                        return Ok(Reply::Failed { status, body, retry_after });
                    }
                }
                Fault::Other => return Ok(Reply::Failed { status, body, retry_after }),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::knowledge::fake_provider::{json, Answer, Fake};
    use reqwest::header::{HeaderName, HeaderValue};

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
        pairs
            .iter()
            .map(|(name, value)| {
                (HeaderName::from_bytes(name.as_bytes()).unwrap(), HeaderValue::from_str(value).unwrap())
            })
            .collect()
    }

    fn short(wait: Option<Duration>) -> Fault {
        Fault::Short { wait, per_minute: None }
    }

    #[test]
    fn the_wait_is_read_from_every_way_providers_state_it() {
        // 2026-01-01T00:00:00Z
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_767_225_600);
        for (pairs, body, wait) in [
            (&[("retry-after", "7")][..], "", 7_000),
            (&[("retry-after", "Thu, 01 Jan 2026 00:00:30 GMT")], "", 30_000),
            (&[("retry-after-ms", "1500")], "", 1_500),
            (&[], r#"{"error":{"details":[{"retryDelay":"53s"}]}}"#, 53_000),
            (&[], "Please retry in 53.5s.", 53_500),
            (&[], "Rate limit reached. Please try again in 6m0s.", 360_000),
            (&[], "try again in 200ms", 200),
            (&[], "try again in 2 minutes", 120_000),
            (&[("x-ratelimit-remaining-requests", "0"), ("x-ratelimit-reset-requests", "1m30s")], "", 90_000),
            (&[("anthropic-ratelimit-tokens-remaining", "0"), ("anthropic-ratelimit-tokens-reset", "2026-01-01T00:00:12Z")], "", 12_000),
            (&[("x-ratelimit-remaining", "0"), ("x-ratelimit-reset", "1767225609000")], "", 9_000),
        ] {
            assert_eq!(classify(429, &headers(pairs), body, now), short(Some(ms(wait))), "{pairs:?} {body}");
        }
        // A reset header of an allowance that is not used up says nothing.
        let spare = headers(&[("x-ratelimit-remaining-requests", "9"), ("x-ratelimit-reset-requests", "1m")]);
        assert_eq!(classify(429, &spare, "slow down", now), short(None));
    }

    #[test]
    fn daily_and_credit_limits_are_told_apart_from_short_ones() {
        let none = HeaderMap::new();
        let now = SystemTime::now();
        let read = |status, body: &str| classify(status, &none, body, now);
        let google_minute = r#"{"error":{"message":"You exceeded your current quota, please check your plan and billing details.","status":"RESOURCE_EXHAUSTED","details":[{"violations":[{"quotaId":"GenerateRequestsPerMinutePerProjectPerModel-FreeTier","quotaValue":"15"}]}]}}"#;
        assert_eq!(read(429, google_minute), Fault::Short { wait: None, per_minute: Some(15) });
        assert_eq!(read(429, "on requests per min (RPM): Limit 3, Used 3"), Fault::Short { wait: None, per_minute: Some(3) });
        let google_day = r#"{"error":{"status":"RESOURCE_EXHAUSTED","details":[{"violations":[{"quotaId":"GenerateRequestsPerDayPerProjectPerModel-FreeTier"}]},{"retryDelay":"40s"}]}}"#;
        assert_eq!(read(429, google_day), Fault::Daily { resets: None });
        assert_eq!(read(429, r#"{"error":{"code":"insufficient_quota"}}"#), Fault::Credit);
        assert_eq!(read(402, ""), Fault::Credit);
        assert_eq!(read(429, "Request too large for model on tokens per min (TPM): Limit 30000, Requested 42000."), Fault::Other);
        assert_eq!(read(400, "Your credit balance is too low"), Fault::Credit);
        assert_eq!(read(503, "The model is overloaded"), Fault::Temporary { wait: None });
        assert_eq!(read(529, ""), Fault::Temporary { wait: None });
        assert_eq!(read(503, r#"{"error":{"status":"RESOURCE_EXHAUSTED"}}"#), short(None));
        assert_eq!(read(401, "no"), Fault::Other);
        assert_eq!(read(400, "bad request"), Fault::Other);
    }

    #[test]
    fn messages_name_the_limit_and_never_look_like_another_failure() {
        for (message, part) in [
            (daily_error("Google", None), "midnight Pacific"),
            (daily_error("", Some(Duration::from_secs(7200))), "in about 2 h"),
            (credit_error("OpenAI", 429), "OpenAI's credit or billing limit"),
            (still_limited_error("Google", Duration::from_secs(55)), "try again in 55 s"),
        ] {
            assert!(message.starts_with("RATE_LIMITED: ") && message.contains(part), "{message}");
            assert!(is_final(&message), "{message}");
            let lower = message.to_lowercase();
            assert!(!["timed out", "cancel", "tool", "function"].iter().any(|w| lower.contains(w)), "{message}");
            assert!(message.len() < 300);
        }
        assert!(!is_final("RATE_LIMITED: Provider rate limited the request (429)"));
    }

    fn quick() -> Limiter {
        Limiter::quick()
    }

    struct Run {
        result: Result<u16, String>,
        seen: Vec<String>,
        paused: Duration,
    }

    async fn send_async(limiter: &Limiter, fake: &Fake, interactive: bool, budget: Duration) -> Run {
        let seen = Mutex::new(Vec::new());
        let report = |message: Option<&str>| {
            seen.lock().unwrap().push(message.unwrap_or("-").to_string());
        };
        let clock = WaitClock::default();
        let client = reqwest::Client::new();
        let mut call = Call::new(limiter, gate_key(&fake.url, "k", "m"), "Google", interactive, &clock, &report)
            .with_budget(budget);
        let result = call.send(|| client.post(&fake.url).body("{}"), |_| false).await.map(|reply| match reply {
            Reply::Ok(response) => response.status().as_u16(),
            Reply::Failed { status, .. } => status.as_u16(),
        });
        drop(call);
        Run { result, seen: seen.into_inner().unwrap(), paused: clock.paused() }
    }

    fn send(limiter: &Limiter, fake: &Fake) -> Run {
        tauri::async_runtime::block_on(send_async(limiter, fake, true, Duration::from_secs(5)))
    }

    const LIMITED: &str = r#"{"error":{"message":"Please retry in 0.3s.","status":"RESOURCE_EXHAUSTED"}}"#;

    #[test]
    fn a_short_limit_is_waited_out_and_the_user_is_told() {
        let fake = Fake::new(vec![json(429, LIMITED), json(200, "{}")]);
        let run = send(&quick(), &fake);
        assert_eq!(run.result, Ok(200));
        let times = fake.times();
        assert!(times[1] - times[0] >= ms(300), "{:?}", times[1] - times[0]);
        assert_eq!(run.seen, ["Waiting for Google's limit, 1 s", "-"]);
        assert!(run.paused >= ms(280), "{:?}", run.paused);
    }

    #[test]
    fn other_requests_learn_of_the_limit_without_running_into_it() {
        let limiter = quick();
        let fake = Fake::new(vec![json(429, LIMITED), json(200, "{}")]);
        let first = tauri::async_runtime::block_on(send_async(&limiter, &fake, true, ms(100)));
        assert!(first.result.unwrap_err().contains("still in force"));
        assert_eq!(send(&limiter, &fake).result, Ok(200));
        let times = fake.times();
        assert_eq!(times.len(), 2);
        assert!(times[1] - times[0] >= ms(300));
    }

    #[test]
    fn a_stated_allowance_paces_the_requests_that_follow() {
        let limiter = quick();
        let body = r#"{"error":{"status":"RESOURCE_EXHAUSTED","details":[{"violations":[{"quotaId":"GenerateRequestsPerMinute","quotaValue":"2"}]},{"retryDelay":"0.05s"}]}}"#;
        let fake = Fake::new(vec![json(429, body), json(200, "{}")]);
        for _ in 0..3 {
            assert_eq!(send(&limiter, &fake).result, Ok(200));
        }
        let times = fake.times();
        // The refusal, then two accepted; the third accepted waits its turn.
        assert_eq!(times.len(), 4);
        assert!(times[3] - times[1] >= ms(590), "{:?}", times[3] - times[1]);
    }

    #[test]
    fn a_waiting_chat_goes_before_waiting_background_work() {
        let limiter = quick();
        let body = r#"{"error":{"status":"RESOURCE_EXHAUSTED","details":[{"violations":[{"quotaId":"GenerateRequestsPerMinute","quotaValue":"1"}]},{"retryDelay":"0.2s"}]}}"#;
        let fake = Fake::new(vec![json(429, body), json(200, "{}")]);
        let order = Mutex::new(Vec::new());
        tauri::async_runtime::block_on(async {
            let _ = send_async(&limiter, &fake, true, ms(50)).await;
            tokio::join!(
                async {
                    send_async(&limiter, &fake, false, Duration::from_secs(5)).await.result.unwrap();
                    order.lock().unwrap().push("background");
                },
                async {
                    tokio::time::sleep(ms(50)).await;
                    send_async(&limiter, &fake, true, Duration::from_secs(5)).await.result.unwrap();
                    order.lock().unwrap().push("chat");
                }
            );
        });
        assert_eq!(*order.lock().unwrap(), ["chat", "background"]);
    }

    #[test]
    fn a_limit_without_a_stated_wait_backs_off_further_each_time() {
        let fake = Fake::new(vec![json(429, "{}"), json(429, "{}"), json(429, "{}"), json(200, "{}")]);
        assert_eq!(send(&quick(), &fake).result, Ok(200));
        let times = fake.times();
        assert!(times[1] - times[0] >= ms(40) && times[3] - times[2] >= ms(160));
    }

    #[test]
    fn a_daily_limit_or_a_long_wait_fails_at_once() {
        for (answer, part) in [
            (json(429, "free-models-per-day"), "daily limit is used up"),
            (Answer::Reply(429, vec![("retry-after".into(), "3600".into())], "{}".into()), "try again in 60 min"),
        ] {
            let fake = Fake::new(vec![answer]);
            let started = Instant::now();
            let error = send(&quick(), &fake).result.unwrap_err();
            assert!(error.contains(part), "{error}");
            assert_eq!(fake.calls(), 1);
            assert!(started.elapsed() < Duration::from_secs(2));
        }
    }

    #[test]
    fn a_request_that_can_never_fit_is_not_waited_for() {
        let quota = r#"{"error":{"status":"RESOURCE_EXHAUSTED","details":[{"violations":[{"quotaId":"GenerateContentInputTokensPerModelPerMinute-FreeTier","quotaValue":"100"}]},{"retryDelay":"30s"}]}}"#;
        for (status, body, limit) in [
            (400, r#"{"error":{"code":"context_length_exceeded","message":"This model's maximum context length is 8192 tokens."}}"#, Some("8192")),
            (400, "prompt is too long: 250000 tokens > 200000 maximum", Some("200000")),
            (400, "The input token count (40000) exceeds the maximum number of tokens allowed (32768).", Some("32768")),
            (413, "payload too big", None),
            (429, "Request too large for gpt on tokens per min (TPM): Limit 30000, Requested 42000.", Some("30000")),
            (429, quota, Some("100")),
        ] {
            let fake = Fake::new(vec![json(status, body)]);
            let limiter = quick();
            let clock = WaitClock::default();
            let report = |_: Option<&str>| panic!("waited for {body}");
            let client = reqwest::Client::new();
            let mut call = Call::new(&limiter, "gate".into(), "Google", true, &clock, &report)
                .with_budget(Duration::from_secs(60));
            call.set_size(4_000);
            let result = tauri::async_runtime::block_on(call.send(|| client.post(&fake.url), |_| false));
            let error = match result {
                Err(error) => error,
                Ok(_) => panic!("not refused: {body}"),
            };
            assert!(error.contains("too large for this model"), "{error}");
            assert_eq!(too_large_limit(&error), limit.map(|l| l.parse().unwrap()), "{error}");
            assert_eq!(fake.calls(), 1);
        }
    }

    #[test]
    fn a_refused_output_allowance_names_the_next_one() {
        for (body, next) in [
            ("max_tokens: 16384 > 8192, which is the maximum allowed number of output tokens", Some(8192)),
            ("max_tokens is too large: 16384. This model supports at most 4096 completion tokens.", Some(4096)),
            ("it has a maxOutputTokens value of 16384 but the supported range is from 1 (inclusive) to 8193 (exclusive).", Some(8192)),
            ("input length and `max_tokens` exceed context limit: 188240 + 16384 > 200000", Some(4096)),
            ("max_tokens must be a number", None),
        ] {
            assert_eq!(lower_allowance(body, 16_384), next, "{body}");
        }
        assert_eq!(lower_allowance("max_tokens: 4096 > 4096 maximum", 4096), None);
    }

    #[test]
    fn temporary_faults_get_three_more_tries_and_refusals_none() {
        for (answer, calls, status) in [
            (json(503, "{}"), 4, Ok(503)),
            (json(500, "{}"), 4, Ok(500)),
            (json(400, "{}"), 1, Ok(400)),
            (json(401, "{}"), 1, Ok(401)),
            (json(404, "{}"), 1, Ok(404)),
        ] {
            let fake = Fake::new(vec![answer]);
            assert_eq!(send(&quick(), &fake).result, status);
            assert_eq!(fake.calls(), calls);
        }
        let fake = Fake::new(vec![Answer::Drop, json(200, "{}")]);
        assert_eq!(send(&quick(), &fake).result, Ok(200));
        assert_eq!(fake.calls(), 2);
    }

    #[test]
    fn a_wait_ends_soon_after_cancel() {
        let fake = Fake::new(vec![Answer::Reply(429, vec![("retry-after".into(), "60".into())], "{}".into())]);
        let limiter = quick();
        // Chat cancel drops the call, as `execute_inner` does.
        let started = Instant::now();
        tauri::async_runtime::block_on(async {
            tokio::select! {
                _ = send_async(&limiter, &fake, true, Duration::from_secs(120)) => panic!("did not wait"),
                _ = tokio::time::sleep(ms(200)) => {}
            }
        });
        assert!(started.elapsed() < ms(1000));
        let gates = limiter.gates();
        assert!(gates.values().all(|gate| gate.interactive_waiting == 0));
    }

    #[test]
    fn a_request_deadline_does_not_count_the_waiting() {
        let clock = WaitClock::default();
        tauri::async_runtime::block_on(async {
            let waits = async {
                let paused = clock.pause();
                tokio::time::sleep(ms(300)).await;
                drop(paused);
                tokio::time::sleep(ms(20)).await;
                1
            };
            assert_eq!(within(ms(200), &clock, waits).await, Some(1));
            assert_eq!(within(ms(100), &clock, tokio::time::sleep(ms(400))).await, None);
        });
    }
}
