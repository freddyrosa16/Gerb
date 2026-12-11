//! How much of the person's plan is used, as Claude Code and Codex report
//! it themselves: Claude Code in a `rate_limit_event` on every turn, Codex
//! in the `rate_limits` of its own session log. Gerb never reads the saved
//! sign-ins to learn it.

use serde_json::Value;

/// The fullest of a plan's usage windows.
#[derive(Clone, Debug, PartialEq)]
pub struct PlanLimit {
    /// "Claude" or "ChatGPT".
    pub plan: &'static str,
    /// From 0 to 100.
    pub percent: f64,
    /// "weekly", "5-hour", or so many hours.
    pub window: String,
    /// Unix seconds.
    pub resets_at: u64,
}

/// Past this, the end of a turn warns and offers the other plan.
pub const WARN_AT: f64 = 80.0;

/// A window's name from its length in minutes.
fn window_name(minutes: u64) -> String {
    match minutes {
        10_080 => "weekly".into(),
        300 => "5-hour".into(),
        m if m % 1440 == 0 => format!("{}-day", m / 1440),
        m => format!("{}-hour", m.div_ceil(60)),
    }
}

/// From Claude Code's `rate_limit_event`.
pub fn from_claude(event: &Value) -> Option<PlanLimit> {
    let info = &event["rate_limit_info"];
    let mut best: Option<PlanLimit> = None;
    for (name, window) in info["unifiedWindows"].as_object()? {
        let Some(used) = window["utilization"].as_f64() else {
            continue;
        };
        // Only the plan's own limits: the weekly one and the 5-hour one.
        // Others, such as extra usage paid beyond the plan, aren't it.
        let window_name = match name.as_str() {
            "seven_day" => "weekly".to_string(),
            "five_hour" => "5-hour".to_string(),
            _ => continue,
        };
        let limit = PlanLimit {
            plan: "Claude",
            percent: used * 100.0,
            window: window_name,
            resets_at: window["resetsAt"].as_u64().unwrap_or(0),
        };
        if best.as_ref().is_none_or(|b| limit.percent > b.percent) {
            best = Some(limit);
        }
    }
    best
}

/// From the `rate_limits` in a Codex session log line.
pub fn from_codex(rate_limits: &Value) -> Option<PlanLimit> {
    let mut best: Option<PlanLimit> = None;
    for key in ["primary", "secondary"] {
        let window = &rate_limits[key];
        let Some(used) = window["used_percent"].as_f64() else {
            continue;
        };
        let limit = PlanLimit {
            plan: "ChatGPT",
            percent: used,
            window: window_name(window["window_minutes"].as_u64().unwrap_or(0)),
            resets_at: window["resets_at"].as_u64().unwrap_or(0),
        };
        if best.as_ref().is_none_or(|b| limit.percent > b.percent) {
            best = Some(limit);
        }
    }
    best
}

/// From the `rateLimits` the Codex app server sends, which name the same
/// numbers in camelCase.
pub fn from_codex_app(rate_limits: &Value) -> Option<PlanLimit> {
    let mut best: Option<PlanLimit> = None;
    for key in ["primary", "secondary"] {
        let window = &rate_limits[key];
        let Some(used) = window["usedPercent"].as_f64() else {
            continue;
        };
        let limit = PlanLimit {
            plan: "ChatGPT",
            percent: used,
            window: window_name(window["windowDurationMins"].as_u64().unwrap_or(0)),
            resets_at: window["resetsAt"].as_u64().unwrap_or(0),
        };
        if best.as_ref().is_none_or(|b| limit.percent > b.percent) {
            best = Some(limit);
        }
    }
    best
}

impl PlanLimit {
    /// Kept between launches as "percent|window|resets_at", so the usage
    /// shows before the first reply.
    pub fn saved(&self) -> String {
        format!("{}|{}|{}", self.percent, self.window, self.resets_at)
    }

    pub fn from_saved(plan: &'static str, text: &str) -> Option<PlanLimit> {
        let mut parts = text.split('|');
        Some(PlanLimit {
            plan,
            percent: parts.next()?.parse().ok()?,
            window: parts.next()?.to_string(),
            resets_at: parts.next()?.parse().ok()?,
        })
    }

    /// "25% of your weekly Claude limit".
    pub fn short(&self) -> String {
        format!(
            "{:.0}% of your {} {} limit",
            self.percent.clamp(0.0, 100.0),
            self.window,
            self.plan
        )
    }

    /// "resets in 3 days" or "resets in 2 hours", from `now` in Unix seconds.
    pub fn resets(&self, now: u64) -> String {
        if self.resets_at <= now {
            return String::new();
        }
        let hours = (self.resets_at - now).div_ceil(3600);
        match hours {
            1 => "resets within the hour".into(),
            h if h < 48 => format!("resets in {h} hours"),
            h => format!("resets in {} days", h.div_ceil(24)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn claude_reports_its_fullest_window() {
        let event = json!({"type": "rate_limit_event", "rate_limit_info": {"unifiedWindows": {
            "seven_day": {"utilization": 0.25, "resetsAt": 1000},
            "five_hour": {"utilization": 0.6, "resetsAt": 500},
            "seven_day_overage_included": {"utilization": 0.9, "resetsAt": 500},
        }}});
        let limit = from_claude(&event).unwrap();
        assert_eq!(limit.window, "5-hour");
        assert!((limit.percent - 60.0).abs() < 0.01);
        assert_eq!(limit.short(), "60% of your 5-hour Claude limit");
    }

    #[test]
    fn the_codex_app_server_reports_too() {
        let limits =
            json!({"primary": {"usedPercent": 4, "windowDurationMins": 10080, "resetsAt": 5}});
        assert_eq!(
            from_codex_app(&limits).unwrap().short(),
            "4% of your weekly ChatGPT limit"
        );
    }

    #[test]
    fn codex_reports_from_its_log() {
        let limits = json!({"primary": {"used_percent": 1.0, "window_minutes": 10080, "resets_at": 200000}, "secondary": null});
        let limit = from_codex(&limits).unwrap();
        assert_eq!(limit.short(), "1% of your weekly ChatGPT limit");
        assert_eq!(limit.resets(0), "resets in 3 days");
        assert_eq!(limit.resets(196_400), "resets within the hour");
    }
}
