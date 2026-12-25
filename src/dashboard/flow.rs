//! The agent to model to project ribbon chart on the Usage page.
use gpui::{
    AnyElement, Bounds, FontWeight, IntoElement, Path, Pixels, Window, canvas, div, point,
    prelude::*, px, rgb, rgba,
};

use super::{
    Dashboard,
    format::{amount, model_name},
    model::{Agents, Flow, Metric, OTHER_HUE},
    theme::with_alpha,
    ui::{Cx, INK, INK2, OneLine, SMALL, figure, note},
};

const NODE_WIDTH: f32 = 9.;
const MIN_GAP: f32 = 14.;
const PROJECT_HUE: u32 = 0xC9C9D0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlowHover {
    Agent(usize),
    Model(usize),
    Project(usize),
    IntoModel(usize),
    IntoProject(usize),
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Span {
    y: f32,
    h: f32,
}

#[derive(Clone, Debug)]
struct Ribbon {
    from: (f32, f32),
    to: (f32, f32),
    thickness: f32,
    color: u32,
    id: FlowHover,
}

impl Ribbon {
    fn top_at(&self, t: f32) -> f32 {
        let eased = t * t * (3. - 2. * t);
        self.from.1 + (self.to.1 - self.from.1) * eased
    }

    fn contains(&self, x: f32, y: f32) -> bool {
        let t = (x - self.from.0) / (self.to.0 - self.from.0);
        if !(0. ..=1.).contains(&t) {
            return false;
        }
        let top = self.top_at(t);
        // Thin ribbons still need something to point at.
        let slack = (3. - self.thickness).max(0.) / 2.;
        (top - slack..=top + self.thickness + slack).contains(&y)
    }

    fn path(&self, bounds: Bounds<Pixels>) -> Path<Pixels> {
        const STEPS: usize = 22;
        let at = |step: usize, offset: f32| {
            let t = step as f32 / STEPS as f32;
            let x = self.from.0 + (self.to.0 - self.from.0) * t;
            point(
                bounds.left() + px(x),
                bounds.top() + px(self.top_at(t) + offset),
            )
        };
        let solid = (point(0., 1.), point(0., 1.), point(0., 1.));
        let thickness = self.thickness.max(0.6);
        let mut path = Path::new(at(0, 0.));
        for step in 0..STEPS {
            let (a, b) = (at(step, 0.), at(step + 1, 0.));
            let (c, d) = (at(step + 1, thickness), at(step, thickness));
            path.push_triangle((a, b, c), solid);
            path.push_triangle((a, c, d), solid);
        }
        path
    }
}

#[derive(Clone, Debug, Default)]
struct Layout {
    height: f32,
    columns: [f32; 3],
    agents: Vec<(usize, Span, f64)>,
    models: Vec<(Span, f64)>,
    projects: Vec<(Span, f64)>,
    ribbons: Vec<Ribbon>,
}

fn stack(values: &[f64], scale: f64, height: f32) -> Vec<Span> {
    let used: f32 = values.iter().map(|value| (value * scale) as f32).sum();
    let gaps = values.len().saturating_sub(1).max(1) as f32;
    let gap = (height - used) / gaps;
    let mut y = if values.len() == 1 { gap / 2. } else { 0. };
    values
        .iter()
        .map(|value| {
            let span = Span {
                y,
                h: (value * scale) as f32,
            };
            y += span.h + gap;
            span
        })
        .collect()
}

fn layout(flow: &Flow, agents: &Agents, room: f32) -> Layout {
    let sums = |count: usize, links: &[(usize, usize, f64)], from: bool| {
        let mut sums = vec![0.; count];
        for (a, b, value) in links {
            sums[if from { *a } else { *b }] += value;
        }
        sums
    };
    let agent_sums = sums(agents.len(), &flow.into_models, true);
    let model_sums = sums(flow.models.len(), &flow.into_models, false);
    let project_sums = sums(flow.projects.len(), &flow.into_projects, false);
    let used: Vec<usize> = (0..agents.len()).filter(|&i| agent_sums[i] > 0.).collect();

    let nodes = used.len().max(model_sums.len()).max(project_sums.len());
    let height = if room >= 600. { 330. } else { 300. };
    let scale = f64::from(height - MIN_GAP * nodes.saturating_sub(1) as f32)
        / flow.total.max(f64::MIN_POSITIVE);
    let (left, right) = if room >= 600. {
        (112., 124.)
    } else {
        (92., 100.)
    };
    let columns = [
        left,
        (left + (room - left - right - NODE_WIDTH) * 0.46).round(),
        room - right - NODE_WIDTH,
    ];
    let used_sums: Vec<f64> = used.iter().map(|&agent| agent_sums[agent]).collect();
    let agent_spans = stack(&used_sums, scale, height);
    let model_spans = stack(&model_sums, scale, height);
    let project_spans = stack(&project_sums, scale, height);

    let mut ribbons = Vec::new();
    let mut agent_out = vec![0.; used.len()];
    let mut model_in = vec![0.; model_sums.len()];
    for (index, &(agent, model, value)) in flow.into_models.iter().enumerate() {
        let Some(row) = used.iter().position(|&a| a == agent) else {
            continue;
        };
        let thickness = (value * scale) as f32;
        ribbons.push(Ribbon {
            from: (columns[0] + NODE_WIDTH, agent_spans[row].y + agent_out[row]),
            to: (columns[1], model_spans[model].y + model_in[model]),
            thickness,
            color: agents.list[agent].color,
            id: FlowHover::IntoModel(index),
        });
        agent_out[row] += thickness;
        model_in[model] += thickness;
    }
    let mut model_out = vec![0.; model_sums.len()];
    let mut project_in = vec![0.; project_sums.len()];
    for (index, &(model, project, value)) in flow.into_projects.iter().enumerate() {
        let thickness = (value * scale) as f32;
        ribbons.push(Ribbon {
            from: (
                columns[1] + NODE_WIDTH,
                model_spans[model].y + model_out[model],
            ),
            to: (columns[2], project_spans[project].y + project_in[project]),
            thickness,
            color: model_color(flow, agents, model),
            id: FlowHover::IntoProject(index),
        });
        model_out[model] += thickness;
        project_in[project] += thickness;
    }
    Layout {
        height,
        columns,
        agents: used
            .into_iter()
            .zip(agent_spans)
            .zip(used_sums)
            .map(|((agent, span), sum)| (agent, span, sum))
            .collect(),
        models: model_spans.into_iter().zip(model_sums).collect(),
        projects: project_spans.into_iter().zip(project_sums).collect(),
        ribbons,
    }
}

fn model_color(flow: &Flow, agents: &Agents, model: usize) -> u32 {
    flow.models[model]
        .agent
        .map_or(OTHER_HUE, |agent| agents.list[agent].color)
}

impl Layout {
    fn hit(&self, x: f32, y: f32) -> Option<FlowHover> {
        let near = |span: &Span| (span.y - 5. ..=span.y + span.h + 5.).contains(&y);
        // Labels sit outside the outer columns and to the right of the middle one.
        if x < self.columns[0] + NODE_WIDTH {
            return self
                .agents
                .iter()
                .find(|(_, span, _)| near(span))
                .map(|(agent, ..)| FlowHover::Agent(*agent));
        }
        if x >= self.columns[2] {
            return self
                .projects
                .iter()
                .position(|(span, _)| near(span))
                .map(FlowHover::Project);
        }
        if (self.columns[1] - 2. ..=self.columns[1] + NODE_WIDTH + 2.).contains(&x)
            && let Some(model) = self.models.iter().position(|(span, _)| near(span))
        {
            return Some(FlowHover::Model(model));
        }
        self.ribbons
            .iter()
            .rev()
            .find(|ribbon| ribbon.contains(x, y))
            .map(|ribbon| ribbon.id)
    }
}

/// Whether `ribbon` belongs to what is being pointed at.
fn is_lit(hover: FlowHover, ribbon: FlowHover, flow: &Flow) -> bool {
    let agent_of = |model: usize| flow.models[model].agent;
    match (hover, ribbon) {
        (FlowHover::Agent(agent), FlowHover::IntoModel(i)) => flow.into_models[i].0 == agent,
        (FlowHover::Agent(agent), FlowHover::IntoProject(i)) => {
            agent_of(flow.into_projects[i].0) == Some(agent)
        }
        (FlowHover::Model(model), FlowHover::IntoModel(i)) => flow.into_models[i].1 == model,
        (FlowHover::Model(model), FlowHover::IntoProject(i)) => flow.into_projects[i].0 == model,
        (FlowHover::Project(project), FlowHover::IntoProject(i)) => {
            flow.into_projects[i].1 == project
        }
        (hover, ribbon) => hover == ribbon,
    }
}

fn describe(hover: FlowHover, flow: &Flow, agents: &Agents, metric: Metric) -> String {
    let sum = |links: &[(usize, usize, f64)], pick: &dyn Fn(&(usize, usize, f64)) -> bool| -> f64 {
        links
            .iter()
            .filter(|link| pick(link))
            .map(|link| link.2)
            .sum()
    };
    let node = |name: &str, value: f64| {
        format!(
            "{name}: {}, {:.0}% of the total",
            amount(metric, value, 2),
            value / flow.total * 100.
        )
    };
    match hover {
        FlowHover::Agent(agent) => node(
            &agents.list[agent].name,
            sum(&flow.into_models, &|link| link.0 == agent),
        ),
        FlowHover::Model(model) => node(
            model_name(&flow.models[model].name),
            sum(&flow.into_models, &|link| link.1 == model),
        ),
        FlowHover::Project(project) => node(
            &flow.projects[project],
            sum(&flow.into_projects, &|link| link.1 == project),
        ),
        FlowHover::IntoModel(index) => {
            let (agent, model, value) = flow.into_models[index];
            format!(
                "{} used {}: {}",
                agents.list[agent].name,
                model_name(&flow.models[model].name),
                amount(metric, value, 2)
            )
        }
        FlowHover::IntoProject(index) => {
            let (model, project, value) = flow.into_projects[index];
            format!(
                "{} on {}: {}",
                model_name(&flow.models[model].name),
                flow.projects[project],
                amount(metric, value, 2)
            )
        }
    }
}

fn paint(
    bounds: Bounds<Pixels>,
    layout: &Layout,
    colors: &[u32],
    lit: &[Option<bool>],
    window: &mut Window,
) {
    // Not one shared layer: GPUI would blend ribbons twice wherever they overlap.
    for (ribbon, lit) in layout.ribbons.iter().zip(lit) {
        let alpha = match lit {
            None => 0x6B,
            Some(true) => 0xCC,
            Some(false) => 0x12,
        };
        window.paint_path(ribbon.path(bounds), rgba(with_alpha(ribbon.color, alpha)));
    }
    let mut node = |x: f32, span: &Span, color: u32| {
        let area = Bounds::new(
            point(bounds.left() + px(x), bounds.top() + px(span.y)),
            gpui::size(px(NODE_WIDTH), px(span.h.max(2.))),
        );
        window.paint_quad(gpui::fill(area, rgb(color)).corner_radii(px(2.)));
    };
    for (agent, span, _) in &layout.agents {
        node(layout.columns[0], span, colors[*agent]);
    }
    for (index, (span, _)) in layout.models.iter().enumerate() {
        node(
            layout.columns[1],
            span,
            colors[colors.len() - layout.models.len() + index],
        );
    }
    for (span, _) in &layout.projects {
        node(layout.columns[2], span, PROJECT_HUE);
    }
}

fn label(name: String, value: Option<String>, middle: f32, align_right: bool) -> gpui::Div {
    let height = if value.is_some() { 34. } else { 18. };
    div()
        .absolute()
        .top(px(middle - height / 2.))
        .h(px(height))
        .flex()
        .flex_col()
        .justify_center()
        .when(align_right, |label| label.items_end())
        .text_size(px(SMALL))
        .line_height(px(17.))
        .child(
            div()
                .max_w_full()
                .one_line()
                .text_color(rgb(INK))
                .child(name),
        )
        .children(value.map(|value| div().text_size(px(12.)).text_color(rgb(INK2)).child(value)))
}

impl Dashboard {
    pub(super) fn flow_section(
        &self,
        flow: &Flow,
        agents: &Agents,
        room: f32,
        cx: &mut Cx<'_>,
    ) -> AnyElement {
        let title = match self.metric {
            Metric::Cost => "Where the money goes",
            Metric::Tokens => "Where the tokens go",
        };
        let layout = layout(flow, agents, room);
        let hover = self.hovered_flow.filter(|hover| {
            // A refresh can remove the thing under the pointer.
            match *hover {
                FlowHover::Agent(i) => i < agents.len(),
                FlowHover::Model(i) => i < flow.models.len(),
                FlowHover::Project(i) => i < flow.projects.len(),
                FlowHover::IntoModel(i) => i < flow.into_models.len(),
                FlowHover::IntoProject(i) => i < flow.into_projects.len(),
            }
        });
        let text = hover.map_or_else(
            || "From agent, to model, to project".to_owned(),
            |hover| describe(hover, flow, agents, self.metric),
        );
        let lit: Vec<Option<bool>> = layout
            .ribbons
            .iter()
            .map(|ribbon| hover.map(|hover| is_lit(hover, ribbon.id, flow)))
            .collect();
        let colors: Vec<u32> = agents
            .list
            .iter()
            .map(|agent| agent.color)
            .chain((0..flow.models.len()).map(|model| model_color(flow, agents, model)))
            .collect();

        let short = |value: f64, span: &Span| (span.h > 26.).then(|| amount(self.metric, value, 0));
        let mut labels = Vec::new();
        for (agent, span, value) in &layout.agents {
            let name = agents.list[*agent].name.clone();
            labels.push(
                label(name, short(*value, span), span.y + span.h / 2., true)
                    .left_0()
                    .w(px(layout.columns[0] - 9.)),
            );
        }
        for (index, (span, value)) in layout.projects.iter().enumerate() {
            let name = flow.projects[index].clone();
            labels.push(
                label(name, short(*value, span), span.y + span.h / 2., false)
                    .left(px(layout.columns[2] + NODE_WIDTH + 8.))
                    .w(px(room - layout.columns[2] - NODE_WIDTH - 8.)),
            );
        }
        let model_labels: Vec<_> = layout
            .models
            .iter()
            .enumerate()
            .map(|(index, (span, _))| {
                div()
                    .absolute()
                    .left(px(layout.columns[1] + NODE_WIDTH + 5.))
                    .top(px(span.y + span.h / 2. - 8.5))
                    .max_w(px((layout.columns[2] - layout.columns[1]) * 0.8))
                    .px(px(4.))
                    .rounded(px(4.))
                    .bg(rgba(0x121214A8))
                    .text_size(px(SMALL))
                    .line_height(px(17.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(INK))
                    .one_line()
                    .child(model_name(&flow.models[index].name).to_owned())
            })
            .collect();

        let height = layout.height;
        let hit_layout = layout.clone();
        div()
            .mt(px(28.))
            .flex()
            .flex_col()
            .child(figure(title))
            .child(note(text).mb(px(14.)))
            .child(
                self.pointer_area("flow", room, height, cx, move |this, at| {
                    let next = at.and_then(|at| hit_layout.hit(at.x, at.y));
                    std::mem::replace(&mut this.hovered_flow, next) != next
                })
                .child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, (), window, _| paint(bounds, &layout, &colors, &lit, window),
                    )
                    .absolute()
                    .size_full(),
                )
                .children(labels)
                .children(model_labels),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{dashboard::model::FlowModel, usage::UsageRow};

    fn sample() -> (Flow, Agents) {
        let agents =
            Agents::from_rows(&["codex", "claude-code", "aider"].map(|provider| UsageRow {
                provider: provider.into(),
                ..UsageRow::default()
            }));
        let model = |name: &str, agent| FlowModel {
            name: name.into(),
            agent,
        };
        let flow = Flow {
            models: vec![model("gpt", Some(0)), model("opus", Some(1))],
            projects: vec!["one".into(), "two".into(), "three".into()],
            into_models: vec![(0, 0, 60.), (1, 1, 40.)],
            into_projects: vec![(0, 0, 50.), (0, 2, 10.), (1, 0, 5.), (1, 1, 35.)],
            total: 100.,
        };
        (flow, agents)
    }

    #[test]
    fn nodes_fit_the_chart_and_ribbons_fill_them_exactly() {
        let (flow, agents) = sample();
        for room in [500., 712., 880.] {
            let layout = layout(&flow, &agents, room);
            assert_eq!(layout.agents.len(), 2, "unused agents are left out");
            let spans = layout
                .agents
                .iter()
                .map(|(_, span, _)| span)
                .chain(layout.models.iter().map(|(span, _)| span))
                .chain(layout.projects.iter().map(|(span, _)| span));
            for span in spans {
                assert!(span.y >= -0.01 && span.y + span.h <= layout.height + 0.01);
            }
            let into_first: f32 = layout
                .ribbons
                .iter()
                .filter(|ribbon| ribbon.to.0 == layout.columns[2])
                .filter(|ribbon| ribbon.to.1 < layout.projects[0].0.h)
                .map(|ribbon| ribbon.thickness)
                .sum();
            assert!((into_first - layout.projects[0].0.h).abs() < 0.01);
        }
    }

    #[test]
    fn pointing_finds_nodes_and_ribbons_and_lights_their_links() {
        let (flow, agents) = sample();
        let layout = layout(&flow, &agents, 712.);
        let (_, codex, _) = layout.agents[0];
        assert_eq!(
            layout.hit(20., codex.y + codex.h / 2.),
            Some(FlowHover::Agent(0))
        );
        let ribbon = &layout.ribbons[1];
        let middle = (ribbon.from.0 + ribbon.to.0) / 2.;
        let hit = layout.hit(middle, ribbon.top_at(0.5) + ribbon.thickness / 2.);
        assert_eq!(hit, Some(FlowHover::IntoModel(1)));
        assert_eq!(layout.hit(middle, -40.), None);

        assert!(is_lit(
            FlowHover::Agent(0),
            FlowHover::IntoProject(1),
            &flow
        ));
        assert!(!is_lit(
            FlowHover::Agent(1),
            FlowHover::IntoProject(1),
            &flow
        ));
        assert!(is_lit(
            FlowHover::Project(0),
            FlowHover::IntoProject(2),
            &flow
        ));
        assert_eq!(
            describe(FlowHover::Project(0), &flow, &agents, Metric::Cost),
            "one: $55.00, 55% of the total"
        );
    }
}
