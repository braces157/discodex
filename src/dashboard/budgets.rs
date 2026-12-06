use gpui::{
    Context, FontWeight, IntoElement, ObjectFit, div, img, prelude::*, px, relative, rgb, rgba,
};

use super::{
    Action, Dashboard,
    controls::chip_button,
    format::{money, sum_cost},
    theme::{
        ACCENT_AMBER, ACCENT_COST, ACCENT_ERR, ACCENT_LIME, ACCENT_POS, Assets, BG_ELEVATED,
        BG_HOVER, BG_RECESSED, BG_SURFACE, BORDER_SUBTLE, FONT_ICON, FONT_MONO, TEXT_MUTED,
        TEXT_PRIMARY, TEXT_SECONDARY, TRACK_BG, provider_display,
    },
};
use crate::{
    config::{BudgetSettings, SubscriptionPlan},
    usage::UsageBundle,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BudgetSlot {
    Daily,
    Weekly,
    Monthly,
}

pub struct BudgetsViewParams<'a> {
    pub bundle: Option<&'a UsageBundle>,
    pub budgets: &'a BudgetSettings,
    pub subscriptions: &'a [SubscriptionPlan],
    pub assets: &'a Assets,
}

fn period_spend(bundle: Option<&UsageBundle>, slot: BudgetSlot) -> (f64, bool) {
    let Some(bundle) = bundle else {
        return (0.0, false);
    };
    let rows = match slot {
        BudgetSlot::Daily => &bundle.last_24h.rows,
        BudgetSlot::Weekly => &bundle.week.rows,
        BudgetSlot::Monthly => &bundle.month.rows,
    };
    let (sum, partial) = sum_cost(rows);
    (sum.unwrap_or(0.0), partial)
}

fn provider_month_value(bundle: Option<&UsageBundle>, provider: &str) -> f64 {
    let Some(bundle) = bundle else {
        return 0.0;
    };
    bundle
        .month
        .rows
        .iter()
        .filter(|r| r.provider == provider)
        .filter_map(|r| r.estimated_cost_usd)
        .sum()
}

fn render_budget_card(
    title: &'static str,
    slot: BudgetSlot,
    spend: f64,
    partial: bool,
    cap: Option<f64>,
    default_preset: f64,
    cx: &mut Context<Dashboard>,
) -> impl IntoElement + use<> {
    let ratio = cap
        .filter(|c| *c > 0.0)
        .map(|c| (spend / c).clamp(0.0, 1.5))
        .unwrap_or(0.0);
    let fill_pct = (ratio as f32).clamp(0.0, 1.0);
    let bar_color = match cap {
        Some(c) if c > 0.0 && spend >= c => ACCENT_ERR,
        Some(c) if c > 0.0 && spend >= c * 0.75 => ACCENT_AMBER,
        Some(_) => ACCENT_POS,
        None => ACCENT_LIME,
    };
    let spend_label = if partial && spend > 0.0 {
        format!("{}*", money(spend))
    } else {
        money(spend)
    };
    let status_label = match cap {
        Some(c) if c > 0.0 => {
            let pct = (spend / c * 100.0).round() as u32;
            format!("{pct}% of {} cap", money(c))
        }
        _ => "No soft cap set".to_owned(),
    };
    let step = match slot {
        BudgetSlot::Daily => 10.0,
        BudgetSlot::Weekly => 50.0,
        BudgetSlot::Monthly => 100.0,
    };
    let slot_id: usize = match slot {
        BudgetSlot::Daily => 0,
        BudgetSlot::Weekly => 1,
        BudgetSlot::Monthly => 2,
    };

    div()
        .flex_1()
        .min_w_0()
        .bg(rgb(BG_SURFACE))
        .border_1()
        .border_color(rgba(BORDER_SUBTLE))
        .rounded(px(10.))
        .p(px(12.))
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(TEXT_MUTED))
                        .child(title),
                )
                .child(
                    div()
                        .font_family(FONT_MONO)
                        .text_size(px(10.5))
                        .text_color(rgb(bar_color))
                        .child(status_label),
                ),
        )
        .child(
            div()
                .font_family(FONT_MONO)
                .text_size(px(18.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(TEXT_PRIMARY))
                .child(spend_label),
        )
        .child(
            div()
                .h(px(6.))
                .w_full()
                .rounded_full()
                .bg(rgba(TRACK_BG))
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .w(relative(fill_pct))
                        .rounded_full()
                        .bg(rgb(bar_color)),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .when(cap.is_none(), |row| {
                    row.child(chip_button(
                        ("budget-set", slot_id),
                        format!("Set {}", money(default_preset)),
                        false,
                        Action::SetBudget(slot, Some(default_preset)),
                        cx,
                    ))
                })
                .when_some(cap, |row, cur| {
                    let can_dec = cur > step;
                    let dec = cur - step;
                    let inc = cur + step;
                    let row = if can_dec {
                        row.child(chip_button(
                            ("budget-dec", slot_id),
                            format!("-${}", step as u64),
                            false,
                            Action::SetBudget(slot, Some(dec)),
                            cx,
                        ))
                    } else {
                        row.child(
                            div()
                                .px(px(8.))
                                .py(px(3.))
                                .rounded(px(6.))
                                .bg(rgb(BG_RECESSED))
                                .border_1()
                                .border_color(rgba(BORDER_SUBTLE))
                                .font_family(FONT_MONO)
                                .text_size(px(10.5))
                                .text_color(rgb(TEXT_MUTED))
                                .child(format!("-${}", step as u64)),
                        )
                    };
                    row.child(chip_button(
                        ("budget-inc", slot_id),
                        format!("+${}", step as u64),
                        false,
                        Action::SetBudget(slot, Some(inc)),
                        cx,
                    ))
                    .child(chip_button(
                        ("budget-clear", slot_id),
                        "Clear",
                        false,
                        Action::SetBudget(slot, None),
                        cx,
                    ))
                }),
        )
}

pub fn render_budgets_view(
    params: BudgetsViewParams<'_>,
    cx: &mut Context<Dashboard>,
) -> impl IntoElement + use<> {
    let (daily_spend, daily_partial) = period_spend(params.bundle, BudgetSlot::Daily);
    let (week_spend, week_partial) = period_spend(params.bundle, BudgetSlot::Weekly);
    let (month_spend, month_partial) = period_spend(params.bundle, BudgetSlot::Monthly);

    let projected_30d = (week_spend / 7.0) * 30.0;
    let total_sub_cost: f64 = params.subscriptions.iter().map(|s| s.monthly_usd).sum();
    let mut counted_providers = std::collections::HashSet::new();
    let total_sub_value: f64 = params
        .subscriptions
        .iter()
        .filter(|s| counted_providers.insert(s.provider.as_str()))
        .map(|s| provider_month_value(params.bundle, &s.provider))
        .sum();
    let portfolio_roi = if total_sub_cost > 0.0 {
        Some(total_sub_value / total_sub_cost)
    } else {
        None
    };

    let gauges = div()
        .flex()
        .gap(px(10.))
        .child(render_budget_card(
            "Last 24h",
            BudgetSlot::Daily,
            daily_spend,
            daily_partial,
            params.budgets.daily_usd,
            50.0,
            cx,
        ))
        .child(render_budget_card(
            "7 Days",
            BudgetSlot::Weekly,
            week_spend,
            week_partial,
            params.budgets.weekly_usd,
            250.0,
            cx,
        ))
        .child(render_budget_card(
            "30 Days",
            BudgetSlot::Monthly,
            month_spend,
            month_partial,
            params.budgets.monthly_usd,
            1000.0,
            cx,
        ));

    let forecast_card = div()
        .bg(rgb(BG_SURFACE))
        .border_1()
        .border_color(rgba(BORDER_SUBTLE))
        .rounded(px(10.))
        .p(px(12.))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(TEXT_MUTED))
                        .child("30-Day Burn-Rate Forecast (from 7d pace)"),
                )
                .child(
                    div()
                        .font_family(FONT_MONO)
                        .text_size(px(16.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(ACCENT_COST))
                        .child(format!("{} / mo", money(projected_30d))),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .items_end()
                .gap(px(3.))
                .child(
                    div()
                        .text_size(px(11.))
                        .text_color(rgb(TEXT_MUTED))
                        .child("Subscription Portfolio ROI (30d)"),
                )
                .child(
                    div()
                        .font_family(FONT_MONO)
                        .text_size(px(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(match portfolio_roi {
                            Some(r) if r >= 1.0 => ACCENT_POS,
                            Some(_) => ACCENT_AMBER,
                            None => TEXT_MUTED,
                        }))
                        .child(match portfolio_roi {
                            Some(r) => format!(
                                "{r:.1}x ({} value / {} sub)",
                                money(total_sub_value),
                                money(total_sub_cost)
                            ),
                            None => "Add a plan below".to_owned(),
                        }),
                ),
        );

    let presets: [(&str, &str, &str, f64); 4] = [
        (
            "preset-antigravity",
            "Antigravity Ultra",
            "antigravity",
            250.0,
        ),
        ("preset-claude", "Claude Max", "claude-code", 200.0),
        ("preset-codex", "Codex Pro", "codex", 200.0),
        ("preset-copilot", "Copilot Pro", "copilot-cli", 10.0),
    ];
    let mut preset_chips = Vec::new();
    for (id, name, provider, monthly_usd) in presets {
        let already = params
            .subscriptions
            .iter()
            .any(|s| s.provider == provider && (s.monthly_usd - monthly_usd).abs() < 0.01);
        if !already {
            preset_chips.push(chip_button(
                id,
                format!("+ {name} (${}/mo)", monthly_usd as u64),
                false,
                Action::AddSubscription(SubscriptionPlan {
                    name: name.to_owned(),
                    provider: provider.to_owned(),
                    monthly_usd,
                }),
                cx,
            ));
        }
    }

    let mut sub_rows = Vec::with_capacity(params.subscriptions.len());
    for (idx, sub) in params.subscriptions.iter().enumerate() {
        let api_val = provider_month_value(params.bundle, &sub.provider);
        let roi = if sub.monthly_usd > 0.0 {
            api_val / sub.monthly_usd
        } else {
            0.0
        };
        let net = api_val - sub.monthly_usd;
        let roi_color = if roi >= 1.0 { ACCENT_POS } else { ACCENT_AMBER };
        let icon = params.assets.provider_icon(&sub.provider);
        let net_label = if net >= 0.0 {
            format!("+{} net value", money(net))
        } else {
            format!("-{} under sub", money(-net))
        };

        sub_rows.push(
            div()
                .border_t_1()
                .border_color(rgba(BORDER_SUBTLE))
                .px(px(12.))
                .py(px(10.))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(9.))
                        .when_some(icon, |row, src| {
                            row.child(
                                img(src)
                                    .size(px(18.))
                                    .rounded(px(4.))
                                    .object_fit(ObjectFit::Contain),
                            )
                        })
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .min_w_0()
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(rgb(TEXT_PRIMARY))
                                        .truncate()
                                        .child(sub.name.clone()),
                                )
                                .child(
                                    div()
                                        .font_family(FONT_MONO)
                                        .text_size(px(10.5))
                                        .text_color(rgb(TEXT_MUTED))
                                        .truncate()
                                        .child(format!(
                                            "{} · {}/mo · {} API value (30d)",
                                            provider_display(&sub.provider),
                                            money(sub.monthly_usd),
                                            money(api_val),
                                        )),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .items_end()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .font_family(FONT_MONO)
                                        .text_size(px(13.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(rgb(roi_color))
                                        .child(format!("{roi:.1}x ROI")),
                                )
                                .child(
                                    div()
                                        .font_family(FONT_MONO)
                                        .text_size(px(10.))
                                        .text_color(rgb(TEXT_SECONDARY))
                                        .child(net_label),
                                ),
                        )
                        .child({
                            let remove_plan = sub.clone();
                            div()
                                .id(("remove-sub", idx))
                                .size(px(24.))
                                .rounded(px(6.))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .justify_center()
                                .font_family(FONT_ICON)
                                .text_size(px(10.))
                                .text_color(rgb(TEXT_MUTED))
                                .hover(|s| s.bg(rgba(BG_HOVER)).text_color(rgb(ACCENT_ERR)))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.act(Action::RemoveSubscription(remove_plan.clone()), cx);
                                }))
                                .child("\u{E711}")
                        }),
                ),
        );
    }

    let subs_card = div()
        .bg(rgb(BG_SURFACE))
        .border_1()
        .border_color(rgba(BORDER_SUBTLE))
        .rounded(px(10.))
        .overflow_hidden()
        .child(
            div()
                .bg(rgb(BG_RECESSED))
                .px(px(12.))
                .py(px(8.))
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(TEXT_PRIMARY))
                        .child("Subscription Plan ROI"),
                )
                .child(
                    div()
                        .font_family(FONT_MONO)
                        .text_size(px(10.5))
                        .text_color(rgb(TEXT_MUTED))
                        .child("Saved to config.toml"),
                ),
        )
        .children(sub_rows)
        .when(params.subscriptions.is_empty(), |card| {
            card.child(
                div()
                    .border_t_1()
                    .border_color(rgba(BORDER_SUBTLE))
                    .px(px(14.))
                    .py(px(14.))
                    .text_size(px(11.5))
                    .text_color(rgb(TEXT_MUTED))
                    .child("Track flat-rate AI coding plans to compare monthly subscription cost against 30-day Standard API base-rate value."),
            )
        })
        .when(!preset_chips.is_empty(), |card| {
            card.child(
                div()
                    .border_t_1()
                    .border_color(rgba(BORDER_SUBTLE))
                    .bg(rgb(BG_RECESSED))
                    .px(px(12.))
                    .py(px(9.))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(5.))
                    .child(
                        div()
                            .px(px(5.))
                            .py(px(2.))
                            .rounded(px(4.))
                            .bg(rgb(BG_ELEVATED))
                            .text_size(px(10.))
                            .text_color(rgb(TEXT_MUTED))
                            .child("Quick add"),
                    )
                    .children(preset_chips),
            )
        });

    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .child(gauges)
        .child(forecast_card)
        .child(subs_card)
}
