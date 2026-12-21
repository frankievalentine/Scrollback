//! Pay-as-you-go prices, used to estimate what a session would have cost.
//! It is an estimate, not a bill: a subscription covers most use, and some
//! harnesses run models at other prices.
//!
//! Claude prices are Anthropic's published API rates (December 2026). The
//! others come from models.dev for the provider's own API (December 2026);
//! a model sold by several providers is priced at its maker's rate.

/// Dollars per million tokens.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rates {
    /// Input that was neither written to nor read from the cache.
    pub input: f64,
    /// Written to a cache that lasts five minutes.
    pub write_5m: f64,
    /// Written to a cache that lasts an hour.
    pub write_1h: f64,
    /// Read back from the cache.
    pub read: f64,
    /// Output, reasoning included.
    pub output: f64,
}

/// A model's prices: its name as people know it, its rates, and the rates
/// for requests whose prompt is longer than the given number of tokens.
pub struct Price {
    pub name: &'static str,
    pub rates: Rates,
    pub long: Option<(u64, Rates)>,
}

impl Price {
    /// The rates for one request with a prompt of `prompt` tokens.
    pub fn rates_for(&self, prompt: u64) -> Rates {
        match self.long {
            Some((above, rates)) if prompt > above => rates,
            _ => self.rates,
        }
    }
}

type Row = (&'static str, &'static str, Rates, Option<(u64, Rates)>);

const TABLE: &[Row] = &[
    ("claude-fable-5-2", "Fable 5.2", Rates { input: 8.0, write_5m: 10.0, write_1h: 16.0, read: 0.2, output: 40.0 }, None),
    ("claude-mythos-5-2", "Mythos 5.2", Rates { input: 8.0, write_5m: 10.0, write_1h: 16.0, read: 0.2, output: 40.0 }, None),
    ("claude-fable-5-1", "Fable 5.1", Rates { input: 10.0, write_5m: 12.5, write_1h: 20.0, read: 0.25, output: 50.0 }, None),
    ("claude-mythos-5-1", "Mythos 5.1", Rates { input: 10.0, write_5m: 12.5, write_1h: 20.0, read: 0.25, output: 50.0 }, None),
    ("claude-fable-5", "Fable 5", Rates { input: 10.0, write_5m: 12.5, write_1h: 20.0, read: 1.0, output: 50.0 }, None),
    ("claude-mythos-5", "Mythos 5", Rates { input: 10.0, write_5m: 12.5, write_1h: 20.0, read: 1.0, output: 50.0 }, None),
    ("claude-opus-5-6", "Opus 5.6", Rates { input: 4.0, write_5m: 5.0, write_1h: 8.0, read: 0.2, output: 20.0 }, None),
    ("claude-opus-5-5", "Opus 5.5", Rates { input: 4.0, write_5m: 5.0, write_1h: 8.0, read: 0.2, output: 20.0 }, None),
    ("claude-opus-5", "Opus 5", Rates { input: 5.0, write_5m: 6.25, write_1h: 10.0, read: 0.5, output: 25.0 }, None),
    ("claude-opus-4-8", "Opus 4.8", Rates { input: 5.0, write_5m: 6.25, write_1h: 10.0, read: 0.5, output: 25.0 }, None),
    ("claude-opus-4-7", "Opus 4.7", Rates { input: 5.0, write_5m: 6.25, write_1h: 10.0, read: 0.5, output: 25.0 }, None),
    ("claude-opus-4-6", "Opus 4.6", Rates { input: 5.0, write_5m: 6.25, write_1h: 10.0, read: 0.5, output: 25.0 }, None),
    ("claude-opus-4-5", "Opus 4.5", Rates { input: 5.0, write_5m: 6.25, write_1h: 10.0, read: 0.5, output: 25.0 }, None),
    ("claude-opus-4-1", "Opus 4.1", Rates { input: 15.0, write_5m: 18.75, write_1h: 30.0, read: 1.5, output: 75.0 }, None),
    ("claude-opus-4", "Opus 4", Rates { input: 15.0, write_5m: 18.75, write_1h: 30.0, read: 1.5, output: 75.0 }, None),
    ("claude-sonnet-5-6", "Sonnet 5.6", Rates { input: 2.0, write_5m: 2.5, write_1h: 4.0, read: 0.1, output: 10.0 }, None),
    ("claude-sonnet-5-5", "Sonnet 5.5", Rates { input: 2.0, write_5m: 2.5, write_1h: 4.0, read: 0.1, output: 10.0 }, None),
    ("claude-sonnet-5", "Sonnet 5", Rates { input: 2.0, write_5m: 2.5, write_1h: 4.0, read: 0.2, output: 10.0 }, None),
    ("claude-sonnet-4-6", "Sonnet 4.6", Rates { input: 3.0, write_5m: 3.75, write_1h: 6.0, read: 0.3, output: 15.0 }, None),
    ("claude-sonnet-4-5", "Sonnet 4.5", Rates { input: 3.0, write_5m: 3.75, write_1h: 6.0, read: 0.3, output: 15.0 }, None),
    ("claude-sonnet-4", "Sonnet 4", Rates { input: 3.0, write_5m: 3.75, write_1h: 6.0, read: 0.3, output: 15.0 }, None),
    ("claude-haiku-5-5", "Haiku 5.5", Rates { input: 0.1, write_5m: 0.125, write_1h: 0.2, read: 0.01, output: 0.5 }, Some((100000, Rates { input: 0.5, write_5m: 0.625, write_1h: 1.0, read: 0.05, output: 2.5 }))),
    ("claude-haiku-4-5", "Haiku 4.5", Rates { input: 1.0, write_5m: 1.25, write_1h: 2.0, read: 0.1, output: 5.0 }, None),
    ("codestral-2508", "Codestral 25.08", Rates { input: 0.3, write_5m: 0.3, write_1h: 0.3, read: 0.03, output: 0.9 }, None),
    ("codestral-latest", "Codestral (latest)", Rates { input: 0.3, write_5m: 0.3, write_1h: 0.3, read: 0.03, output: 0.9 }, None),
    ("deepseek-flash", "DeepSeek V4.1 Flash 1214", Rates { input: 0.15, write_5m: 0.15, write_1h: 0.15, read: 0.003, output: 0.6 }, None),
    ("deepseek-v4-flash", "DeepSeek V4 Flash", Rates { input: 0.15, write_5m: 0.15, write_1h: 0.15, read: 0.003, output: 0.6 }, None),
    ("gemini-2-5-flash", "Gemini 2.5 Flash", Rates { input: 0.3, write_5m: 0.3, write_1h: 0.3, read: 0.03, output: 2.5 }, None),
    ("gemini-2-5-flash-lite", "Gemini 2.5 Flash-Lite", Rates { input: 0.1, write_5m: 0.1, write_1h: 0.1, read: 0.01, output: 0.4 }, None),
    ("gemini-3-1-flash-lite", "Gemini 3.1 Flash Lite", Rates { input: 0.25, write_5m: 0.25, write_1h: 0.25, read: 0.025, output: 1.5 }, None),
    ("gemini-3-1-pro-preview", "Gemini 3.1 Pro Preview", Rates { input: 2.0, write_5m: 2.0, write_1h: 2.0, read: 0.2, output: 12.0 }, Some((200000, Rates { input: 4.0, write_5m: 4.0, write_1h: 4.0, read: 0.4, output: 18.0 }))),
    ("gemini-3-5-flash", "Gemini 3.5 Flash", Rates { input: 1.5, write_5m: 1.5, write_1h: 1.5, read: 0.15, output: 9.0 }, None),
    ("gemini-3-5-flash-lite", "Gemini 3.5 Flash Lite", Rates { input: 0.3, write_5m: 0.3, write_1h: 0.3, read: 0.03, output: 2.5 }, None),
    ("gemini-3-6-flash", "Gemini 3.6 Flash", Rates { input: 1.5, write_5m: 1.5, write_1h: 1.5, read: 0.15, output: 7.5 }, None),
    ("gemini-3-7-flash", "Gemini 3.7 Flash", Rates { input: 1.5, write_5m: 1.5, write_1h: 1.5, read: 0.15, output: 7.5 }, None),
    ("gemini-3-8-flash", "Gemini 3.8 Flash", Rates { input: 1.5, write_5m: 1.5, write_1h: 1.5, read: 0.15, output: 7.5 }, None),
    ("gemini-3-flash-preview", "Gemini 3 Flash Preview", Rates { input: 0.5, write_5m: 0.5, write_1h: 0.5, read: 0.05, output: 3.0 }, None),
    ("glm-4-5", "GLM-4.5", Rates { input: 0.6, write_5m: 0.6, write_1h: 0.6, read: 0.11, output: 2.2 }, None),
    ("glm-4-5-air", "GLM-4.5-Air", Rates { input: 0.2, write_5m: 0.2, write_1h: 0.2, read: 0.03, output: 1.1 }, None),
    ("glm-4-5-flash", "GLM-4.5-Flash", Rates { input: 0.0, write_5m: 0.0, write_1h: 0.0, read: 0.0, output: 0.0 }, None),
    ("glm-4-5v", "GLM-4.5V", Rates { input: 0.6, write_5m: 0.6, write_1h: 0.6, read: 0.11, output: 1.8 }, None),
    ("glm-4-6", "GLM-4.6", Rates { input: 0.6, write_5m: 0.6, write_1h: 0.6, read: 0.11, output: 2.2 }, None),
    ("glm-4-6v", "GLM-4.6V", Rates { input: 0.3, write_5m: 0.3, write_1h: 0.3, read: 0.05, output: 0.9 }, None),
    ("glm-4-6v-flash", "GLM-4.6V-Flash", Rates { input: 0.0, write_5m: 0.0, write_1h: 0.0, read: 0.0, output: 0.0 }, None),
    ("glm-4-7", "GLM-4.7", Rates { input: 0.6, write_5m: 0.6, write_1h: 0.6, read: 0.11, output: 2.2 }, None),
    ("glm-4-7-flash", "GLM-4.7-Flash", Rates { input: 0.0, write_5m: 0.0, write_1h: 0.0, read: 0.0, output: 0.0 }, None),
    ("glm-4-7-flashx", "GLM-4.7-FlashX", Rates { input: 0.07, write_5m: 0.07, write_1h: 0.07, read: 0.01, output: 0.4 }, None),
    ("glm-5", "GLM-5", Rates { input: 1.0, write_5m: 1.0, write_1h: 1.0, read: 0.2, output: 3.2 }, None),
    ("glm-5-1", "GLM-5.1", Rates { input: 1.4, write_5m: 1.4, write_1h: 1.4, read: 0.26, output: 4.4 }, None),
    ("glm-5-2", "GLM-5.2", Rates { input: 1.4, write_5m: 1.4, write_1h: 1.4, read: 0.26, output: 4.4 }, None),
    ("glm-5-3", "GLM-5.3", Rates { input: 1.4, write_5m: 1.4, write_1h: 1.4, read: 0.26, output: 4.4 }, None),
    ("glm-5-3-flash", "GLM-5.3-Flash", Rates { input: 0.15, write_5m: 0.15, write_1h: 0.15, read: 0.03, output: 0.5 }, None),
    ("glm-5-3-flashx", "GLM-5.3-FlashX", Rates { input: 0.37, write_5m: 0.37, write_1h: 0.37, read: 0.075, output: 1.25 }, None),
    ("glm-5-3-flashx-legal", "GLM-5.3-FlashX-Legal", Rates { input: 0.37, write_5m: 0.37, write_1h: 0.37, read: 0.075, output: 1.25 }, None),
    ("glm-5-4", "GLM-5.4", Rates { input: 1.4, write_5m: 1.4, write_1h: 1.4, read: 0.26, output: 4.4 }, None),
    ("glm-5-turbo", "GLM-5-Turbo", Rates { input: 1.2, write_5m: 1.2, write_1h: 1.2, read: 0.24, output: 4.0 }, None),
    ("glm-5v-turbo", "GLM-5V-Turbo", Rates { input: 1.2, write_5m: 1.2, write_1h: 1.2, read: 0.24, output: 4.0 }, None),
    ("gpt-5-1", "GPT-5.1", Rates { input: 1.25, write_5m: 1.25, write_1h: 1.25, read: 0.125, output: 10.0 }, None),
    ("gpt-5-2", "GPT-5.2", Rates { input: 1.75, write_5m: 1.75, write_1h: 1.75, read: 0.175, output: 14.0 }, None),
    ("gpt-5-3-codex", "GPT-5.3 Codex", Rates { input: 1.75, write_5m: 1.75, write_1h: 1.75, read: 0.175, output: 14.0 }, None),
    ("gpt-5-4", "GPT-5.4", Rates { input: 2.5, write_5m: 2.5, write_1h: 2.5, read: 0.25, output: 15.0 }, Some((272000, Rates { input: 5.0, write_5m: 5.0, write_1h: 5.0, read: 0.5, output: 22.5 }))),
    ("gpt-5-4-mini", "GPT-5.4 mini", Rates { input: 0.75, write_5m: 0.75, write_1h: 0.75, read: 0.075, output: 4.5 }, None),
    ("gpt-5-4-nano", "GPT-5.4 nano", Rates { input: 0.2, write_5m: 0.2, write_1h: 0.2, read: 0.02, output: 1.25 }, None),
    ("gpt-5-5", "GPT-5.5", Rates { input: 5.0, write_5m: 5.0, write_1h: 5.0, read: 0.5, output: 30.0 }, Some((272000, Rates { input: 10.0, write_5m: 10.0, write_1h: 10.0, read: 1.0, output: 45.0 }))),
    ("gpt-5-6", "GPT-5.6", Rates { input: 5.0, write_5m: 6.25, write_1h: 6.25, read: 0.5, output: 30.0 }, Some((272000, Rates { input: 10.0, write_5m: 12.5, write_1h: 12.5, read: 1.0, output: 45.0 }))),
    ("gpt-5-6-luna", "GPT-5.6 Luna", Rates { input: 0.2, write_5m: 0.25, write_1h: 0.25, read: 0.02, output: 1.2 }, Some((272000, Rates { input: 0.4, write_5m: 0.5, write_1h: 0.5, read: 0.04, output: 1.8 }))),
    ("gpt-5-6-sol", "GPT-5.6 Sol", Rates { input: 5.0, write_5m: 6.25, write_1h: 6.25, read: 0.5, output: 30.0 }, Some((272000, Rates { input: 10.0, write_5m: 12.5, write_1h: 12.5, read: 1.0, output: 45.0 }))),
    ("gpt-5-6-terra", "GPT-5.6 Terra", Rates { input: 2.0, write_5m: 2.5, write_1h: 2.5, read: 0.2, output: 12.0 }, Some((272000, Rates { input: 4.0, write_5m: 5.0, write_1h: 5.0, read: 0.4, output: 18.0 }))),
    ("grok-4-20-0309-non-reasoning", "Grok 4.20 (Non-Reasoning)", Rates { input: 1.25, write_5m: 1.25, write_1h: 1.25, read: 0.2, output: 2.5 }, Some((200000, Rates { input: 2.5, write_5m: 2.5, write_1h: 2.5, read: 0.4, output: 5.0 }))),
    ("grok-4-20-0309-reasoning", "Grok 4.20 (Reasoning)", Rates { input: 1.25, write_5m: 1.25, write_1h: 1.25, read: 0.2, output: 2.5 }, Some((200000, Rates { input: 2.5, write_5m: 2.5, write_1h: 2.5, read: 0.4, output: 5.0 }))),
    ("grok-4-20-multi-agent-0309", "Grok 4.20 Multi-Agent", Rates { input: 1.25, write_5m: 1.25, write_1h: 1.25, read: 0.2, output: 2.5 }, Some((200000, Rates { input: 2.5, write_5m: 2.5, write_1h: 2.5, read: 0.4, output: 5.0 }))),
    ("grok-4-3", "Grok 4.3", Rates { input: 1.25, write_5m: 1.25, write_1h: 1.25, read: 0.2, output: 2.5 }, Some((200000, Rates { input: 2.5, write_5m: 2.5, write_1h: 2.5, read: 0.4, output: 5.0 }))),
    ("grok-4-5", "Grok 4.5", Rates { input: 2.0, write_5m: 2.0, write_1h: 2.0, read: 0.3, output: 6.0 }, Some((200000, Rates { input: 4.0, write_5m: 4.0, write_1h: 4.0, read: 0.6, output: 12.0 }))),
    ("grok-4-6", "Grok 4.6", Rates { input: 2.0, write_5m: 2.0, write_1h: 2.0, read: 0.5, output: 6.0 }, Some((200000, Rates { input: 4.0, write_5m: 4.0, write_1h: 4.0, read: 1.0, output: 12.0 }))),
    ("grok-4-7", "Grok 4.7", Rates { input: 2.0, write_5m: 2.0, write_1h: 2.0, read: 0.5, output: 6.0 }, Some((200000, Rates { input: 4.0, write_5m: 4.0, write_1h: 4.0, read: 1.0, output: 12.0 }))),
    ("kimi-k2-6", "Kimi K2.6", Rates { input: 0.95, write_5m: 0.95, write_1h: 0.95, read: 0.16, output: 4.0 }, None),
    ("kimi-k2-7-code", "Kimi K2.7 Code", Rates { input: 0.95, write_5m: 0.95, write_1h: 0.95, read: 0.19, output: 4.0 }, None),
    ("kimi-k2-7-code-highspeed", "Kimi K2.7 Code HighSpeed", Rates { input: 1.9, write_5m: 1.9, write_1h: 1.9, read: 0.38, output: 8.0 }, None),
    ("kimi-k3", "Kimi K3", Rates { input: 3.0, write_5m: 3.0, write_1h: 3.0, read: 0.3, output: 15.0 }, None),
    ("kimi-k3-1-pro-highspeed", "Kimi K3.1 Pro Highspeed", Rates { input: 4.0, write_5m: 4.0, write_1h: 4.0, read: 0.2, output: 20.0 }, None),
    ("minimax-m2", "MiniMax-M2", Rates { input: 0.3, write_5m: 0.3, write_1h: 0.3, read: 0.3, output: 1.2 }, None),
    ("minimax-m2-1", "MiniMax-M2.1", Rates { input: 0.3, write_5m: 0.375, write_1h: 0.375, read: 0.03, output: 1.2 }, None),
    ("minimax-m2-5", "MiniMax-M2.5", Rates { input: 0.3, write_5m: 0.375, write_1h: 0.375, read: 0.03, output: 1.2 }, None),
    ("minimax-m2-5-highspeed", "MiniMax-M2.5-highspeed", Rates { input: 0.6, write_5m: 0.375, write_1h: 0.375, read: 0.03, output: 2.4 }, None),
    ("minimax-m2-7", "MiniMax-M2.7", Rates { input: 0.3, write_5m: 0.375, write_1h: 0.375, read: 0.06, output: 1.2 }, None),
    ("minimax-m2-7-highspeed", "MiniMax-M2.7-highspeed", Rates { input: 0.6, write_5m: 0.375, write_1h: 0.375, read: 0.06, output: 2.4 }, None),
    ("minimax-m3", "MiniMax-M3", Rates { input: 0.3, write_5m: 0.3, write_1h: 0.3, read: 0.06, output: 1.2 }, Some((512000, Rates { input: 0.6, write_5m: 0.6, write_1h: 0.6, read: 0.12, output: 2.4 }))),
    ("minimax-m3-1-flash", "MiniMax-M3.1-Flash", Rates { input: 0.15, write_5m: 0.15, write_1h: 0.15, read: 0.015, output: 0.6 }, None),
    ("minimax-m4", "MiniMax-M4", Rates { input: 0.8, write_5m: 0.8, write_1h: 0.8, read: 0.05, output: 3.1 }, None),
    ("minimax-m4-highspeed", "MiniMax-M4-Highspeed", Rates { input: 1.6, write_5m: 1.6, write_1h: 1.6, read: 0.1, output: 6.2 }, None),
    ("mistral-large-2512", "Mistral Large 3", Rates { input: 0.5, write_5m: 0.5, write_1h: 0.5, read: 0.05, output: 1.5 }, None),
    ("mistral-large-4", "Mistral Large 4", Rates { input: 0.7, write_5m: 0.7, write_1h: 0.7, read: 0.07, output: 2.1 }, None),
    ("mistral-large-latest", "Mistral Large (latest)", Rates { input: 0.7, write_5m: 0.7, write_1h: 0.7, read: 0.07, output: 2.1 }, None),
    ("mistral-medium-2604", "Mistral Medium 3.5", Rates { input: 1.5, write_5m: 1.5, write_1h: 1.5, read: 0.15, output: 7.5 }, None),
    ("mistral-medium-latest", "Mistral Medium (latest)", Rates { input: 1.5, write_5m: 1.5, write_1h: 1.5, read: 0.15, output: 7.5 }, None),
    ("mistral-small-2603", "Mistral Small 4", Rates { input: 0.15, write_5m: 0.15, write_1h: 0.15, read: 0.015, output: 0.6 }, None),
    ("mistral-small-latest", "Mistral Small (latest)", Rates { input: 0.15, write_5m: 0.15, write_1h: 0.15, read: 0.015, output: 0.6 }, None),
];

/// The form model names are compared in: lower case, without a provider
/// prefix, a date stamp or a context-size note, with dots as dashes.
pub fn normal(model: &str) -> String {
    let model = model.trim().to_lowercase();
    let model = model.rsplit('/').next().unwrap_or(&model);
    let model = model.split(['@', '[']).next().unwrap_or(model);
    let mut name = model.replace(['.', '_', ':'], "-");
    // `claude-haiku-4-5-20251001`
    if let Some((head, tail)) = name.rsplit_once('-') {
        if tail.len() == 8 && tail.chars().all(|c| c.is_ascii_digit()) {
            name = head.to_string();
        }
    }
    name
}

/// Models that cost nothing to run: ones served on this computer and the
/// free tiers some harnesses offer.
pub fn is_free(model: &str) -> bool {
    let lower = model.to_lowercase();
    let local = ["ollama/", "llama.cpp/", "lmstudio/", "local/"];
    local.iter().any(|prefix| lower.starts_with(prefix))
        || lower.ends_with("-free")
        || lower.ends_with(":free")
}

/// The price of a model, matched by name. A name the table does not hold
/// exactly takes the longest entry it starts with, so `gpt-5-4-2026-03-01`
/// is priced as `gpt-5-4`.
pub fn of(model: &str) -> Option<Price> {
    let name = normal(model);
    if name.is_empty() {
        return None;
    }
    let found = TABLE.iter().find(|row| row.0 == name).or_else(|| {
        TABLE
            .iter()
            .filter(|row| name.starts_with(row.0) && name[row.0.len()..].starts_with('-'))
            .max_by_key(|row| row.0.len())
    })?;
    Some(Price { name: found.1, rates: found.2, long: found.3 })
}

/// How people know a model: `Opus 5.5` for `claude-opus-5-5`, and the
/// model's own name when the table does not hold it.
pub fn display(model: &str) -> String {
    match of(model) {
        Some(price) => price.name.to_string(),
        None => model.rsplit('/').next().unwrap_or(model).to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_matched_loosely() {
        assert_eq!(of("claude-opus-5-5").unwrap().name, "Opus 5.5");
        assert_eq!(of("anthropic/claude-opus-5.5").unwrap().name, "Opus 5.5");
        assert_eq!(of("claude-haiku-4-5-20251001").unwrap().name, "Haiku 4.5");
        assert_eq!(of("claude-opus-5-5[1m]").unwrap().name, "Opus 5.5");
        assert_eq!(of("gpt-5.4").unwrap().rates.output, 15.0);
        // A longer name takes the closest entry, not the shortest.
        assert_eq!(of("claude-opus-4-5-extra").unwrap().name, "Opus 4.5");
        assert!(of("claude-opus-4-1").unwrap().rates.input > 10.0);
        assert!(of("someones-own-model").is_none());
    }

    #[test]
    fn long_prompts_cost_more_where_the_price_says_so() {
        let haiku = of("claude-haiku-5-5").unwrap();
        assert_eq!(haiku.rates_for(90_000).input, 0.1);
        assert_eq!(haiku.rates_for(150_000).input, 0.5);
        assert_eq!(of("claude-opus-5-5").unwrap().rates_for(900_000).input, 4.0);
    }

    #[test]
    fn local_and_free_models_are_known_to_be_free() {
        assert!(is_free("ollama/qwen3:30b"));
        assert!(is_free("opencode/deepseek-v4-flash-free"));
        assert!(!is_free("claude-opus-5-5"));
    }
}
