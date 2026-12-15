use rune::tok::type_;
use rune::{Cx, El, col, el, row, text};
use rune_kit::{BarChart, LineChart, Markdown, TextArea};

use crate::app::{AppState, CONTENT_MAX_WIDTH};
use crate::theme::AnvilKit;

/// Deterministic sample Markdown answer covering tables, code fences, Mermaid, math, and links.
pub const SAMPLE_ANSWER_MD: &str = include_str!("../../tests/fixtures/rendering/answer.md");

const SAMPLE_CHARTS_SPEC: &str = include_str!("../../tests/fixtures/rendering/charts.spec");

/// Sample chart datasets loaded from `tests/fixtures/rendering/charts.spec`.
#[derive(Clone, Debug, PartialEq)]
pub struct ProbeChartFixture {
    pub bar_title: &'static str,
    pub bars: Vec<(&'static str, f32)>,
    pub line_title: &'static str,
    pub line_series: &'static str,
    pub line_target_series: &'static str,
    pub line_labels: Vec<&'static str>,
    pub line_values: Vec<f32>,
    pub line_target_values: Vec<f32>,
}

/// Parses the deterministic `charts.spec` fixture into bar and line chart inputs.
pub fn sample_charts() -> ProbeChartFixture {
    let mut bar_title = "Bar Chart";
    let mut bars = Vec::new();
    let mut line_title = "Line Chart";
    let mut line_series = "Value";
    let mut line_target_series = "Target";
    let mut line_labels = Vec::new();
    let mut line_values = Vec::new();
    let mut line_target_values = Vec::new();

    for raw in SAMPLE_CHARTS_SPEC.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(v) = line.strip_prefix("bar_title=") {
            bar_title = v;
        } else if let Some(v) = line.strip_prefix("bar=") {
            if let Some((label, num)) = v.split_once('|')
                && let Ok(val) = num.parse::<f32>()
            {
                bars.push((label, val));
            }
        } else if let Some(v) = line.strip_prefix("line_title=") {
            line_title = v;
        } else if let Some(v) = line.strip_prefix("line_series=") {
            line_series = v;
        } else if let Some(v) = line.strip_prefix("line_target=") {
            line_target_series = v;
        } else if let Some(v) = line.strip_prefix("line_point=") {
            let mut parts = v.split('|');
            if let (Some(label), Some(num), Some(target)) =
                (parts.next(), parts.next(), parts.next())
                && let (Ok(val), Ok(tval)) = (num.parse::<f32>(), target.parse::<f32>())
            {
                line_labels.push(label);
                line_values.push(val);
                line_target_values.push(tval);
            }
        }
    }

    ProbeChartFixture {
        bar_title,
        bars,
        line_title,
        line_series,
        line_target_series,
        line_labels,
        line_values,
        line_target_values,
    }
}

fn allows_probe_link(url: &str) -> bool {
    url.starts_with("anvil-cite:") || url.starts_with("https://") || url.starts_with("http://")
}

/// Builds the full Milestone 0 rendering feasibility probe view.
pub fn view(state: &AppState, _cx: &mut Cx<AppState>) -> El {
    let tokens = AnvilKit::tokens(state.dark);
    let kit = AnvilKit::kit(state.dark);
    let charts = sample_charts();

    let clicked_text = match state.clicked_link.as_deref() {
        Some(url) => format!("Last link: {url}"),
        None => "Last link: none".to_string(),
    };
    let draft_text = format!("Draft chars: {}", state.draft.text.chars().count());
    let toggle_label = if state.dark {
        "Theme: Dark"
    } else {
        "Theme: Light"
    };

    let theme_toggle = el()
        .key("theme-toggle")
        .role("switch")
        .label(format!("Toggle dark theme ({toggle_label})"))
        .checked(state.dark)
        .focusable(true)
        .tab_always(true)
        .press_on_return()
        .focus_ring(2.0, 2.0, kit.c.border_focus)
        .px(12.0)
        .py(6.0)
        .radius(kit.radius.md)
        .fill(kit.c.bg_button_neutral)
        .border(1.0, kit.c.border_strong)
        .on_press(|s: &mut AppState| s.dark = !s.dark)
        .child(
            text(toggle_label)
                .font(kit.ty.small_medium)
                .color(tokens.secondary_foreground),
        );

    let header = row()
        .key("probe-header")
        .w_full()
        .items_center()
        .gap(12.0)
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .gap(4.0)
                .child(
                    text("Anvil Rendering Probe")
                        .key("probe-title")
                        .role("heading")
                        .font(type_::TITLE)
                        .color(kit.c.text_base),
                )
                .child(
                    row()
                        .gap(16.0)
                        .child(
                            text(clicked_text)
                                .key("probe-clicked-link")
                                .font(kit.ty.mono)
                                .color(kit.c.text_accent),
                        )
                        .child(
                            text(draft_text)
                                .key("probe-draft-status")
                                .font(kit.ty.mono)
                                .color(kit.c.text_muted),
                        ),
                ),
        )
        .child(theme_toggle);

    let answer_md = Markdown::new(SAMPLE_ANSWER_MD)
        .key("probe-markdown")
        .streaming_motion(false)
        .selectable(true)
        .link_targets(allows_probe_link)
        .on_link(|s: &mut AppState, url| s.clicked_link = Some(url.to_owned()))
        .build(&kit);

    let answer_card = col()
        .key("probe-answer-card")
        .role("region")
        .label("Sample answer")
        .w_full()
        .padding(16.0)
        .gap(12.0)
        .radius(kit.radius.md)
        .fill(kit.c.bg_base)
        .border(1.0, kit.c.border_base)
        .child(answer_md);

    let bar_chart = BarChart::new("probe-bar-chart")
        .label(charts.bar_title)
        .bars(charts.bars)
        .horizontal()
        .build(&kit);

    let line_chart = LineChart::new("probe-line-chart")
        .label(charts.line_title)
        .labels(charts.line_labels)
        .series(charts.line_series, charts.line_values)
        .series(charts.line_target_series, charts.line_target_values)
        .height(140.0)
        .build(&kit);

    let charts_card = col()
        .key("probe-charts-card")
        .role("region")
        .label("Sample charts")
        .w_full()
        .padding(16.0)
        .gap(16.0)
        .radius(kit.radius.md)
        .fill(tokens.surface_sunken)
        .border(1.0, kit.c.border_base)
        .child(
            text(charts.bar_title)
                .key("probe-bar-title")
                .font(kit.ty.small_medium)
                .color(kit.c.text_base),
        )
        .child(bar_chart)
        .child(
            text(charts.line_title)
                .key("probe-line-title")
                .font(kit.ty.small_medium)
                .color(kit.c.text_base),
        )
        .child(line_chart);

    let composer = col()
        .key("probe-composer-region")
        .role("region")
        .label("Composer")
        .w_full()
        .gap(8.0)
        .child(
            TextArea::new(&state.draft)
                .label("Message composer")
                .placeholder("Ask a follow-up...")
                .width(None)
                .rows(3)
                .on_edit(|s: &mut AppState| &mut s.draft)
                .build(&kit),
        );

    let header_band = col()
        .w_full()
        .px(24.0)
        .pt(20.0)
        .pb(12.0)
        .items_center()
        .fill(kit.c.bg_deep)
        .child(header.w_full().max_w(CONTENT_MAX_WIDTH));

    let header_divider = el().w_full().h(1.0).fill(kit.c.border_base);

    let content = col()
        .key("probe-content")
        .role("region")
        .label("Rendering Probe Workspace")
        .w_full()
        .max_w(CONTENT_MAX_WIDTH)
        .gap(16.0)
        .child(answer_card)
        .child(charts_card)
        .child(composer);

    let scroller = col()
        .key("probe-scroll")
        .w_full()
        .grow(1.0)
        .shrink()
        .min_h(0.0)
        .scroll(rune::ScrollSpec::default())
        .padding(24.0)
        .items_center()
        .child(content);

    col()
        .key("probe-shell")
        .role("main")
        .label("Anvil Rendering Probe")
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(kit.c.page)
        .child(header_band)
        .child(header_divider)
        .child(scroller)
}
