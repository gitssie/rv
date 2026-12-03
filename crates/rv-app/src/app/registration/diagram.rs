//! Read-only rendering of the engine definition. Presentation order never drives execution.
use super::projection::{
    contains_phase, nodes, overview_edges, overview_slots, root, stage_position, step_finished,
};
use super::{view::label, *};
use crate::{assets::FunctionIcon, theme};
use gpui::prelude::FluentBuilder as _;
use gpui_component::{
    Icon, IconName, Sizable, StyledExt,
    badge::Badge,
    breadcrumb::Breadcrumb,
    button::{Button, ButtonVariants},
    group_box::{GroupBox, GroupBoxVariants},
    h_flex,
    list::ListItem,
    separator::Separator,
    spinner::Spinner,
    v_flex,
};

const STAGES: [&str; 6] = [
    "preparation",
    "register",
    "verify",
    "post",
    "backup",
    "done",
];
fn stage_icon(id: &str) -> Icon {
    match id {
        "preparation" => IconName::Settings2.into(),
        "register" => FunctionIcon::Edit.into(),
        "verify" => FunctionIcon::Mail.into(),
        "post" => FunctionIcon::User.into(),
        "backup" => FunctionIcon::Archive.into(),
        "done" => IconName::CircleCheck.into(),
        "discard" => FunctionIcon::Clean.into(),
        "blocked" => IconName::TriangleAlert.into(),
        "discarded" => FunctionIcon::Trash.into(),
        _ => IconName::Play.into(),
    }
}
// Connections compose native separators and direction icons; no custom painting.
fn connector(show: bool, direction: IconName, cx: &App) -> AnyElement {
    if matches!(direction, IconName::ArrowDown) {
        return v_flex()
            .w_4()
            .h_6()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .when(show, |el| {
                el.child(Separator::vertical().h_2().color(theme::muted(cx)))
                    .child(Icon::new(direction).text_color(theme::muted(cx)))
            })
            .into_any_element();
    }
    h_flex()
        .w_6()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .when(show, |el| {
            let left = matches!(direction, IconName::ArrowLeft);
            let arrow = Icon::new(direction).text_color(theme::muted(cx));
            let line = Separator::horizontal().w_2().color(theme::muted(cx));
            if left {
                el.child(arrow).child(line)
            } else {
                el.child(line).child(arrow)
            }
        })
        .into_any_element()
}

impl AddressBookApp {
    pub(super) fn render_registration_graph_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let state = &self.registration;
        let Some(graph) = &state.graph else {
            return div().into_any_element();
        };
        let expanded = state
            .expanded
            .as_deref()
            .filter(|id| nodes(graph).any(|n| n["id"] == *id));
        let stage_label = stage_position(graph, state.current())
            .map(|(position, total)| format!("当前阶段 {position}/{total}"))
            .unwrap_or_else(|| "当前阶段".to_owned());
        crate::ui::tool_actions()
            .id("registration-flow-header")
            .flex_wrap()
            .flex_shrink_0()
            .child(
                Button::new("registration-overview")
                    .ghost()
                    .icon(FunctionIcon::Registration)
                    .accessibility_label("注册流程")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.registration.expanded = None;
                        this.registration.selected_node = None;
                        this.registration.resume_node = None;
                        cx.notify();
                    })),
            )
            .when_some(expanded, |row, id| {
                row.child(Breadcrumb::new().child(label(id)))
            })
            .child(div().flex_1())
            .child(
                Button::new("registration-locate")
                    .outline()
                    .icon(FunctionIcon::Locate)
                    .label(stage_label)
                    .accessibility_label("定位当前阶段")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.registration.resume_node = None;
                        if let (Some(graph), Some(value)) =
                            (&this.registration.graph, this.registration.current())
                        {
                            let phase = if value["status"] == "blocked" {
                                value["resume_state"]
                                    .as_str()
                                    .or(value["error"]["phase"].as_str())
                            } else {
                                value["phase"].as_str()
                            }
                            .unwrap_or("");
                            let id = nodes(graph)
                                .find(|n| n["value"] == phase)
                                .and_then(|n| n["id"].as_str());
                            let selected = id.map(str::to_owned);
                            let group = id
                                .and_then(|id| root(graph, id))
                                .filter(|id| nodes(graph).any(|n| n["parent"] == *id))
                                .map(str::to_owned);
                            this.registration.selected_node = selected;
                            this.registration.expanded = group;
                        }
                        cx.notify();
                    })),
            )
            .child(self.render_registration_actions(cx))
            .into_any_element()
    }
    pub(super) fn render_registration_graph(
        &self,
        width: Pixels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = &self.registration;
        let Some(graph) = &state.graph else {
            return crate::ui::empty_state("正在读取注册流程…", cx).into_any_element();
        };
        let expanded = state
            .expanded
            .as_deref()
            .filter(|id| nodes(graph).any(|n| n["id"] == *id));
        GroupBox::new()
            .id("registration-flow-panel")
            .normal()
            .min_w_0()
            .flex_shrink_0()
            .content_style(StyleRefinement::default().min_w_0().gap_3())
            .child(if let Some(group) = expanded {
                self.render_registration_steps(graph, group, cx)
            } else {
                self.render_registration_overview(graph, width, cx)
            })
            .into_any_element()
    }
    fn registration_node_active(&self, graph: &Value, id: &str) -> bool {
        let Some(current) = self.registration.current() else {
            return false;
        };
        let phase = if current["status"] == "blocked" {
            current["resume_state"]
                .as_str()
                .or(current["error"]["phase"].as_str())
        } else {
            current["phase"].as_str()
        };
        phase.is_some_and(|phase| contains_phase(graph, id, phase))
    }
    fn registration_node_running(&self, graph: &Value, id: &str) -> bool {
        self.registration.execution.is_some()
            && self.registration.selected_run().is_some_and(|run| {
                Some(&run.id) == self.registration.active_run.as_ref()
                    && run.projection["status"] == "running"
            })
            && self.registration_node_active(graph, id)
    }
    fn render_registration_overview(
        &self,
        graph: &Value,
        width: Pixels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let stages = STAGES
            .into_iter()
            .filter(|id| nodes(graph).any(|n| n["id"] == *id))
            .collect::<Vec<_>>();
        // Match the approved two-row overview at wide sizes; narrower panes wrap
        // into a smaller snake without shrinking controls or clipping labels.
        let columns = if width >= px(520.) {
            3
        } else if width >= px(340.) {
            2
        } else {
            1
        };
        let edges = overview_edges(graph);
        let rows = stages.chunks(columns).collect::<Vec<_>>();
        let mut overview = v_flex().w_full().min_w_0().gap_0();
        for (row_index, chunk) in rows.iter().enumerate() {
            let reverse = row_index % 2 == 1 && columns > 1;
            let ids = overview_slots(chunk, columns, reverse);
            let mut row = h_flex().w_full().min_w_0().items_center().gap_0();
            for (offset, slot) in ids.iter().enumerate() {
                if offset > 0 {
                    let linked = ids[offset - 1]
                        .zip(*slot)
                        .is_some_and(|(previous, current)| {
                            let (source, target) = if reverse {
                                (current, previous)
                            } else {
                                (previous, current)
                            };
                            edges.contains(&(source.into(), target.into()))
                        });
                    row = row.child(connector(
                        linked,
                        if reverse {
                            IconName::ArrowLeft
                        } else {
                            IconName::ArrowRight
                        },
                        cx,
                    ));
                }
                let Some(id) = *slot else {
                    row = row.child(div().flex_1().min_w_0());
                    continue;
                };
                let number = STAGES
                    .iter()
                    .position(|candidate| *candidate == id)
                    .unwrap_or(0)
                    + 1;
                let id = id.to_owned();
                let click_id = id.clone();
                let compound = nodes(graph).any(|n| n["parent"] == id);
                let active = self.registration_node_active(graph, &id);
                let running = self.registration_node_running(graph, &id);
                let completed = id == "done"
                    && self
                        .registration
                        .current()
                        .is_some_and(|value| value["status"] == "completed");
                let highlighted =
                    active || self.registration.selected_node.as_deref() == Some(id.as_str());
                let surface = theme::registration_stage_surface(highlighted, completed, cx);
                let border = theme::registration_stage_border(highlighted, completed, cx);
                let badge_color = theme::registration_badge_surface(cx);
                row = row.child(
                    div()
                        .id(SharedString::from(format!("registration-stage-hit-{id}")))
                        .flex_1()
                        .min_w_0()
                        .cursor_pointer()
                        .rounded(theme::radius(cx))
                        .bg(surface)
                        .when(!highlighted && !completed, |el| {
                            el.hover(|style| style.bg(theme::hover(cx)))
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.registration.selected_node = Some(click_id.clone());
                            this.registration.expanded = compound.then(|| click_id.clone());
                            cx.notify();
                        }))
                        .child(
                            GroupBox::new()
                                .id(SharedString::from(format!("registration-stage-{id}")))
                                .outline()
                                .flex_1()
                                .min_w_0()
                                .content_style(
                                    StyleRefinement::default().min_w_0().border_color(border),
                                )
                                .child(
                                    h_flex()
                                        .w_full()
                                        .min_w_0()
                                        .items_center()
                                        .gap_2()
                                        .child(stage_icon(&id).large().flex_shrink_0().text_color(
                                            if completed {
                                                theme::success(cx)
                                            } else if highlighted {
                                                theme::accent(cx)
                                            } else {
                                                theme::ink(cx)
                                            },
                                        ))
                                        .child(
                                            crate::typography::caption(label(&id), cx)
                                                .flex_1()
                                                .min_w_0()
                                                .text_color(theme::ink(cx))
                                                .font_normal(),
                                        )
                                        .child(if running {
                                            div()
                                                .w_6()
                                                .h_6()
                                                .flex_shrink_0()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .child(
                                                    Spinner::new().small().color(theme::accent(cx)),
                                                )
                                                .into_any_element()
                                        } else {
                                            div()
                                                .w_6()
                                                .h_6()
                                                .flex_shrink_0()
                                                .pt_2()
                                                .pr_1()
                                                .child(
                                                    Badge::new()
                                                        .count(number)
                                                        .color(badge_color)
                                                        .child(div().w_4().h_4()),
                                                )
                                                .into_any_element()
                                        }),
                                )
                                .map(|node| {
                                    if running {
                                        node.with_animation(
                                            "registration-stage-breathing",
                                            Animation::new(Duration::from_millis(1800))
                                                .repeat()
                                                .with_easing(ease_in_out),
                                            move |node, phase| {
                                                node.content_style(
                                                    StyleRefinement::default()
                                                        .min_w_0()
                                                        .border_color(
                                                            theme::registration_stage_pulse_border(
                                                                border, phase,
                                                            ),
                                                        ),
                                                )
                                            },
                                        )
                                        .into_any_element()
                                    } else {
                                        node.into_any_element()
                                    }
                                }),
                        ),
                );
            }
            overview = overview.child(row);
            if let Some(next) = rows.get(row_index + 1) {
                let source = chunk.last().unwrap();
                let target = next.first().unwrap();
                // Mirror the node-row flex tracks, including native arrow slots.
                let channel = if reverse { 0 } else { columns - 1 };
                let mut transition = h_flex().w_full().items_center().gap_0();
                for column in 0..columns {
                    if column > 0 {
                        transition = transition.child(div().w_6().flex_shrink_0());
                    }
                    transition =
                        transition.child(h_flex().flex_1().min_w_0().justify_center().when(
                            column == channel,
                            |slot| {
                                slot.child(connector(
                                    edges.contains(&(source.to_string(), target.to_string())),
                                    IconName::ArrowDown,
                                    cx,
                                ))
                            },
                        ));
                }
                overview = overview.child(transition);
            }
        }
        overview.into_any_element()
    }
    fn render_registration_steps(
        &self,
        graph: &Value,
        group: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = &self.registration;
        let steps = nodes(graph)
            .filter(|node| node["parent"] == group)
            .filter_map(|node| node["id"].as_str())
            .collect::<Vec<_>>();
        v_flex()
            .id("registration-step-list")
            .w_full()
            .min_w_0()
            .gap_1()
            .max_h(px(360.))
            .overflow_y_scroll()
            .children(steps.into_iter().enumerate().map(|(index, id)| {
                let active = self.registration_node_active(graph, id);
                let running = self.registration_node_running(graph, id);
                let completed = !active && step_finished(graph, id, &state.events);
                let blocked = active
                    && state
                        .current()
                        .is_some_and(|value| value["status"] == "blocked");
                let selected = state.selected_node.as_deref() == Some(id);
                let armed = state.resume_node.as_ref().is_some_and(|(run_id, node)| {
                    node == id
                        && state.selected_run().is_some_and(|run| {
                            &run.id == run_id
                                && run.has_checkpoint
                                && self
                                    .selected
                                    .is_some_and(|device| run.device_id == device.to_string())
                        })
                });
                let indicator = if running {
                    Spinner::new()
                        .small()
                        .color(theme::accent(cx))
                        .into_any_element()
                } else if blocked {
                    Icon::new(IconName::TriangleAlert)
                        .small()
                        .text_color(theme::warning(cx))
                        .into_any_element()
                } else if completed {
                    Icon::new(IconName::Check)
                        .small()
                        .text_color(theme::success(cx))
                        .into_any_element()
                } else {
                    Badge::new()
                        .dot()
                        .color(theme::muted(cx))
                        .child(div().w_2().h_2())
                        .into_any_element()
                };
                let click_id = id.to_owned();
                ListItem::new(SharedString::from(format!("registration-step-{id}")))
                    .w_full()
                    .selected(selected || active)
                    .when(running || armed, |row| {
                        row.border_1().border_color(theme::accent(cx))
                    })
                    .child(
                        h_flex()
                            .w_full()
                            .min_w_0()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .w_5()
                                    .h_5()
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(indicator),
                            )
                            .child(
                                crate::typography::caption(format!("{:02}", index + 1), cx)
                                    .w_6()
                                    .flex_shrink_0(),
                            )
                            .child(
                                crate::typography::label(label(id), cx)
                                    .flex_1()
                                    .min_w_0()
                                    .text_color(if active || completed {
                                        theme::ink(cx)
                                    } else {
                                        theme::muted(cx)
                                    }),
                            ),
                    )
                    .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                        if this
                            .registration
                            .resume_node
                            .as_ref()
                            .is_some_and(|(_, node)| node != &click_id)
                        {
                            this.registration.resume_node = None;
                        }
                        this.registration.selected_node = Some(click_id.clone());
                        if event.click_count() >= 2
                            && !this.read_only
                            && this.registration.execution.is_none()
                            && !this.registration.loading
                        {
                            if let Some(run) = this.registration.selected_run().filter(|run| {
                                run.has_checkpoint
                                    && this
                                        .selected
                                        .is_some_and(|device| run.device_id == device.to_string())
                            }) {
                                this.registration.resume_node =
                                    Some((run.id.clone(), click_id.clone()));
                            }
                        }
                        cx.notify();
                    }))
            }))
            .into_any_element()
    }
}
