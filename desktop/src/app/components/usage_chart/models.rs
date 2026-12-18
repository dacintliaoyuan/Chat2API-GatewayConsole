//! A sparse projection shared by the plot, its legend and both readouts.
//! Rank once per scope and metric. Visibility never promotes another model.
use std::collections::{BTreeMap, HashSet};

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{App, Hsla};

use super::ChartMetric;
use crate::usage::{exact_grouped, AmountKind, ModelUsage};

const LEADERS: usize = 5;

#[derive(Default, Clone, Copy, Debug)]
pub(super) struct Reading {
    pub(super) count: Option<i64>,
    missing: bool,
    lower: bool,
    estimated: bool,
}

impl Reading {
    fn sample(row: &ModelUsage, metric: ChartMetric) -> Self {
        let (count, kind) = match metric {
            ChartMetric::Tokens => (row.token_count, row.token_kind),
            ChartMetric::Requests => (row.request_count, row.request_kind),
        };
        Self {
            count,
            missing: count.is_none(),
            lower: kind == AmountKind::AtLeast,
            estimated: kind == AmountKind::Estimate,
        }
    }

    fn add(&mut self, other: Self) {
        self.estimated |= other.estimated;
        self.missing |= other.missing;
        self.lower |= other.lower;
        if let Some(value) = other.count {
            let old = self.count.unwrap_or(0);
            self.lower |= old.checked_add(value).is_none();
            self.count = Some(old.saturating_add(value));
        }
    }

    pub(super) fn text(self) -> String {
        let Some(n) = self.count else {
            return "—".into();
        };
        let prefix = if self.lower || self.missing {
            "≥ "
        } else if self.estimated {
            "约 "
        } else {
            ""
        };
        format!("{prefix}{}", exact_grouped(n))
    }
}

#[derive(Default)]
pub(crate) struct Series {
    pub name: String,
    pub members: Vec<String>,
    pub hidden: bool,
    pub(super) points: BTreeMap<usize, Reading>,
    total: Reading,
    color: Option<usize>,
}

impl Series {
    pub(crate) fn same_model(&self, other: &Self) -> bool {
        // The aggregate has no colour slot. Even a real model named
        // “其他” must never be mistaken for the aggregate.
        match (self.color, other.color) {
            (None, None) => true,
            (Some(_), Some(_)) => self.name == other.name,
            _ => false,
        }
    }

    pub(crate) fn color(&self, cx: &App) -> Hsla {
        crate::app::theme::model_color(cx.theme(), self.color)
    }

    pub(crate) fn volume(&self) -> Option<i64> {
        self.total.count
    }

    pub(crate) fn total(&self) -> String {
        self.total.text()
    }

    pub(crate) fn sample(&self, index: usize) -> Option<String> {
        self.points.get(&index).map(|r| r.text())
    }

    pub(super) fn count(&self, index: usize) -> Option<i64> {
        self.points.get(&index)?.count
    }
}

#[derive(Default)]
pub(crate) struct Projection {
    pub series: Vec<Series>,
    pub remainder: usize,
    pub folded: bool,
    pub(super) filtered: bool,
}

impl Projection {
    pub(crate) fn new(
        data: &[Vec<ModelUsage>],
        metric: ChartMetric,
        hidden: &HashSet<String>,
        expand: bool,
    ) -> Self {
        let mut index = BTreeMap::<&str, Series>::new();
        for (slot, bucket) in data.iter().enumerate() {
            for item in bucket {
                let value = Reading::sample(item, metric);
                let series = index.entry(item.model.as_str()).or_default();
                series.points.entry(slot).or_default().add(value);
                series.total.add(value);
            }
        }
        let mut series = index
            .into_iter()
            .enumerate()
            .map(|(n, (name, mut series))| {
                series.name = name.into();
                series.color = Some(n);
                series.hidden = hidden.contains(name);
                series.members.push(name.into());
                series
            })
            .collect::<Vec<_>>();
        series.sort_by(|a, b| {
            b.total
                .count
                .cmp(&a.total.count)
                .then_with(|| a.name.cmp(&b.name))
        });
        let remainder = series.len().saturating_sub(LEADERS);
        let folded = remainder > 0 && !expand;
        // A hidden model can be inside a still visible aggregate.
        let filtered = series.iter().any(|s| s.hidden);
        if folded {
            let mut rest = Series {
                name: if series[..LEADERS].iter().any(|s| s.name == "其他") {
                    "其他（合并）".into()
                } else {
                    "其他".into()
                },
                hidden: true,
                ..Series::default()
            };
            for line in series.drain(LEADERS..) {
                rest.members.extend(line.members);
                if line.hidden {
                    continue;
                }
                rest.hidden = false;
                rest.total.add(line.total);
                for (i, n) in line.points {
                    rest.points.entry(i).or_default().add(n);
                }
            }
            series.push(rest);
        }
        Self {
            series,
            remainder,
            folded,
            filtered,
        }
    }

    pub(crate) fn visible(&self) -> impl Iterator<Item = (usize, &Series)> {
        self.series.iter().enumerate().filter(|(_, s)| !s.hidden)
    }

    pub(crate) fn values_at(&self, index: usize) -> impl Iterator<Item = (&Series, String)> {
        self.visible()
            .filter_map(move |(_, line)| Some((line, line.sample(index)?)))
    }

    pub(super) fn peak(&self, stacked: bool) -> i64 {
        if !stacked {
            return self
                .visible()
                .flat_map(|(_, s)| s.points.values().filter_map(|r| r.count))
                .max()
                .unwrap_or(0);
        }
        let mut totals = BTreeMap::<usize, i64>::new();
        for (_, line) in self.visible() {
            for (&i, n) in &line.points {
                if let Some(v) = n.count {
                    let value = totals.entry(i).or_default();
                    *value = value.saturating_add(v);
                }
            }
        }
        totals.into_values().max().unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn model(id: usize, tokens: Option<i64>, requests: i64) -> ModelUsage {
        ModelUsage {
            token_kind: AmountKind::Reported,
            request_kind: AmountKind::Reported,
            model: format!("m{id}"),
            token_count: tokens,
            request_count: Some(requests),
            tokens: tokens.map(|n| n.to_string()).unwrap_or_else(|| "—".into()),
            requests: requests.to_string(),
        }
    }
    #[test]
    fn totals_preserve_precision_even_without_a_localized_prefix() {
        let mut row = model(0, Some(3), 2);
        row.token_kind = AmountKind::AtLeast;
        row.request_kind = AmountKind::Estimate;
        let data = [vec![row]];
        let series = |metric| {
            Projection::new(&data, metric, &HashSet::new(), false)
                .series
                .remove(0)
        };
        assert_eq!(series(ChartMetric::Tokens).total(), "≥ 3");
        assert_eq!(series(ChartMetric::Requests).total(), "约 2");
    }

    #[test]
    fn ranks_by_metric_and_keeps_missing_samples_out_of_the_stack() {
        let mut rows = (0..7)
            .map(|i| model(i, Some(10 - i as i64), i as i64))
            .collect::<Vec<_>>();
        rows.push(model(7, None, 8));
        let data = [rows, vec![model(0, Some(0), 0), model(5, None, 1)], vec![]];
        let collapsed = Projection::new(&data, ChartMetric::Tokens, &HashSet::new(), false);
        assert_eq!(collapsed.series.len(), 6);
        assert_eq!(collapsed.series[0].name, "m0");
        assert_eq!(collapsed.series[0].count(1), Some(0));
        assert_eq!(collapsed.series[0].count(2), None);
        assert_eq!(collapsed.series[5].members, ["m5", "m6", "m7"]);
        assert_eq!(collapsed.series[5].sample(0).as_deref(), Some("≥ 9"));
        assert_eq!(collapsed.series[5].count(1), None);
        assert!(!collapsed.filtered);
        assert_eq!(collapsed.peak(true), 49);
        assert_eq!(collapsed.peak(false), 10);
        let open = Projection::new(&data, ChartMetric::Tokens, &HashSet::new(), true);
        assert_eq!(open.peak(true), collapsed.peak(true));
        assert!(open.series.iter().all(|s| s.members.len() == 1));
        let requests = Projection::new(&data, ChartMetric::Requests, &HashSet::new(), false);
        assert_eq!(requests.series[0].name, "m7");
        assert_eq!(requests.series[0].color, open.series[7].color);
        let hidden = Projection::new(
            &data,
            ChartMetric::Tokens,
            &HashSet::from(["m6".to_owned()]),
            false,
        );
        assert_eq!(hidden.series[5].count(0), Some(5));
        assert!(hidden.filtered);
        assert!(hidden.series.iter().all(|row| !row.hidden));
        assert_eq!(hidden.peak(true), 45);
    }

    #[gpui_kit::test]
    fn expanded_models_stay_distinct_from_the_first_colors_and_the_remainder(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use crate::config::ThemeMode;
        use gpui_kit::component::ActiveTheme as _;
        cx.update(gpui_kit::init);
        cx.update(|cx| {
            for mode in [ThemeMode::Dark, ThemeMode::Light] {
                crate::app::theme::apply_theme_mode(mode, None, cx);
                let theme = cx.theme();
                let colors: Vec<_> = (0..80)
                    .map(Some)
                    .chain([None])
                    .map(|slot| crate::app::theme::model_color(theme, slot))
                    .collect();
                if mode == ThemeMode::Light {
                    for slot in [
                        theme.chart_1,
                        theme.chart_2,
                        theme.chart_3,
                        theme.chart_4,
                        theme.chart_5,
                    ] {
                        assert!(colors[..8].contains(&slot), "保留浅色主题原有图表色");
                    }
                }
                for (i, color) in colors.iter().enumerate() {
                    let a = gpui_kit::Rgba::from(*color);
                    for (j, prior) in colors[..i].iter().enumerate() {
                        let b = gpui_kit::Rgba::from(*prior);
                        let distance =
                            ((a.r - b.r).powi(2) + (a.g - b.g).powi(2) + (a.b - b.b).powi(2))
                                .sqrt()
                                * 255.;
                        let minimum = if i < 24 || (i == 80 && j < 24) {
                            34.
                        } else {
                            26.
                        };
                        assert!(distance >= minimum, "{mode:?} {i}/{j}: {distance:.1}");
                    }
                }
            }
        });
    }

    #[gpui_kit::test]
    fn dark_series_keep_midtones_and_their_distinct_hues(cx: &mut gpui_kit::TestAppContext) {
        cx.update(gpui_kit::init);
        cx.update(|cx| {
            crate::app::theme::apply_theme_mode(crate::config::ThemeMode::Dark, None, cx);
            let mut colors = Vec::new();
            for color in (0..80).map(Some).chain([None]) {
                let paint = Series {
                    color,
                    ..Series::default()
                }
                .color(cx);
                let rgb = gpui_kit::Rgba::from(paint);
                let channel = |v: f32| {
                    if v <= 0.04045 {
                        v / 12.92
                    } else {
                        ((v + 0.055) / 1.055).powf(2.4)
                    }
                };
                let light =
                    0.2126 * channel(rgb.r) + 0.7152 * channel(rgb.g) + 0.0722 * channel(rgb.b);
                assert!((0.18..0.35).contains(&light), "{color:?}: {light:.3}");
                assert!(!colors.contains(&paint));
                colors.push(paint);
            }
        });
    }
}
