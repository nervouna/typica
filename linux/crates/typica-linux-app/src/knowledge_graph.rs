use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::f64::consts::TAU;
use std::rc::{Rc, Weak};

use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use typica_linux_core::{
    GraphEdge, GraphLoadRunner, GraphLoadTicket, GraphNode, GraphOutcome, GraphResolveRunner,
    GraphResolveTicket, GraphSnapshot, GraphSource, LinuxCoreError,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphFolderChoice {
    pub id: Option<String>,
    pub label: String,
    pub is_vault: bool,
}

#[derive(Debug, Clone)]
pub struct GraphDialogSnapshot {
    pub is_app_locked: bool,
    pub vault_unlocked: bool,
    pub is_signed_in_or_configured: bool,
    pub folders: Vec<GraphFolderChoice>,
    pub is_loading: bool,
    pub resolving_item_id: Option<String>,
    pub snapshot: GraphSnapshot,
    pub is_remote: bool,
    pub includes_vault: bool,
    pub degraded_fallback: bool,
    pub notice: Option<String>,
    pub error_message: Option<String>,
}

pub trait GraphUiContext {
    fn snapshot_graph(&self) -> GraphDialogSnapshot;
    fn tokio_handle(&self) -> tokio::runtime::Handle;
    fn begin_graph_load(
        &mut self,
        folder_id: Option<&str>,
        include_vault: bool,
        prefer_remote: bool,
    ) -> Result<GraphLoadRunner, LinuxCoreError>;
    fn finish_graph_load(
        &mut self,
        ticket: &GraphLoadTicket,
        result: Result<GraphOutcome, LinuxCoreError>,
    ) -> bool;
    fn cancel_graph_load(&mut self);
    fn begin_resolve_graph_item(
        &mut self,
        item_id: &str,
    ) -> Result<GraphResolveRunner, LinuxCoreError>;
    fn finish_resolve_graph_item(
        &mut self,
        ticket: &GraphResolveTicket,
        result: Result<(), LinuxCoreError>,
    ) -> Result<bool, LinuxCoreError>;
    fn cancel_graph_resolve(&mut self);
    fn clear_graph_error(&mut self);
    fn close_graph_dialog_state(&mut self);
}

type GraphEdgeTarget<'a> = (&'a GraphEdge, Option<&'a GraphNode>);
type ConnectedGraphEdges<'a> = (Vec<GraphEdgeTarget<'a>>, Vec<GraphEdgeTarget<'a>>);
type CanvasRenderData = (GraphSnapshot, String, Option<String>);
type RefreshUiCallback = Rc<dyn Fn()>;
type RefreshUiSlot = RefCell<Option<RefreshUiCallback>>;
type ResolveItemCallback = Rc<dyn Fn(String)>;
type ResolveItemSlot = RefCell<Option<ResolveItemCallback>>;

#[derive(Clone, Default)]
pub struct KnowledgeGraphHandle {
    close_and_clear: Rc<RefreshUiSlot>,
}

impl KnowledgeGraphHandle {
    pub fn close_and_clear(&self) {
        let cb = self.close_and_clear.borrow_mut().take();
        if let Some(func) = cb {
            func();
        }
    }
}

pub(crate) fn visible_folder_choices(
    folders: &[GraphFolderChoice],
    source: GraphSource,
    vault_unlocked: bool,
) -> Vec<GraphFolderChoice> {
    let mut out = Vec::with_capacity(folders.len() + 1);
    out.push(GraphFolderChoice {
        id: None,
        label: "All Folders".to_string(),
        is_vault: false,
    });
    for choice in folders {
        if choice.id.is_none() {
            continue;
        }
        if choice.is_vault && (source.is_remote() || !vault_unlocked) {
            continue;
        }
        out.push(choice.clone());
    }
    out
}

pub(crate) fn filter_graph_nodes<'a>(
    snapshot: &'a GraphSnapshot,
    query: &str,
) -> Vec<&'a GraphNode> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return snapshot.nodes.iter().collect();
    }
    snapshot
        .nodes
        .iter()
        .filter(|node| {
            node.title.to_lowercase().contains(&needle)
                || node.id.to_lowercase().contains(&needle)
                || node.kind.to_string().to_lowercase().contains(&needle)
        })
        .collect()
}

pub(crate) fn connected_edges<'a>(
    snapshot: &'a GraphSnapshot,
    node_id: &str,
) -> ConnectedGraphEdges<'a> {
    let by_id: HashMap<&str, &GraphNode> = snapshot
        .nodes
        .iter()
        .map(|node| (node.id.as_str(), node))
        .collect();
    let outgoing = snapshot
        .edges
        .iter()
        .filter(|edge| edge.source == node_id)
        .map(|edge| (edge, by_id.get(edge.target.as_str()).copied()))
        .collect();
    let incoming = snapshot
        .edges
        .iter()
        .filter(|edge| edge.target == node_id)
        .map(|edge| (edge, by_id.get(edge.source.as_str()).copied()))
        .collect();
    (outgoing, incoming)
}

pub(crate) fn graph_canvas_positions(
    nodes: &[&GraphNode],
    width: f64,
    height: f64,
) -> Vec<(String, f64, f64)> {
    let count = nodes.len();
    if count == 0 {
        return Vec::new();
    }
    let cx = (width * 0.5).max(40.0);
    let cy = (height * 0.5).max(40.0);
    if count == 1 {
        return vec![(nodes[0].id.clone(), cx, cy)];
    }
    let radius = (width.min(height) * 0.35).max(28.0);
    nodes
        .iter()
        .enumerate()
        .map(|(idx, node)| {
            let angle = (idx as f64) * TAU / (count as f64) - std::f64::consts::FRAC_PI_2;
            let x = cx + radius * angle.cos();
            let y = cy + radius * angle.sin();
            (node.id.clone(), x, y)
        })
        .collect()
}

pub(crate) fn node_badge_text(node: &GraphNode) -> String {
    if node.from_vault {
        format!("{} · Vault", node.kind)
    } else {
        node.kind.to_string()
    }
}

pub(crate) fn truncate_graph_label(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return "Untitled".to_string();
    }
    let char_count = trimmed.chars().count();
    if char_count <= max_chars || max_chars <= 1 {
        return trimmed.to_string();
    }
    let mut out: String = trimmed.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}

fn clear_list_box(list: &gtk4::ListBox) {
    while let Some(child) = list.first_child() {
        list.remove(&child);
    }
}

fn invoke_refresh_ui(refresh_weak: &Weak<RefreshUiSlot>) {
    let Some(cell) = refresh_weak.upgrade() else {
        return;
    };
    let cb = cell.borrow().as_ref().map(Rc::clone);
    if let Some(func) = cb {
        func();
    }
}

pub fn present_knowledge_graph_dialog<C: GraphUiContext + 'static>(
    parent: &impl IsA<gtk4::Widget>,
    ctx: Rc<RefCell<C>>,
    on_item_opened: Rc<dyn Fn()>,
) -> KnowledgeGraphHandle {
    let dialog = adw::Dialog::builder()
        .title("Knowledge Graph")
        .content_width(920)
        .content_height(640)
        .build();
    dialog.add_css_class("typica-graph-dialog");

    let toolbar = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    let refresh_btn = gtk4::Button::with_label("Refresh");
    header.pack_end(&refresh_btn);
    toolbar.add_top_bar(&header);

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    root.set_margin_top(10);
    root.set_margin_bottom(10);
    root.set_margin_start(12);
    root.set_margin_end(12);

    let controls_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    let source_dropdown = gtk4::DropDown::from_strings(&["Local SQLite", "Remote Server"]);
    let folder_dropdown = gtk4::DropDown::from_strings(&["All Folders"]);
    let include_vault_toggle = gtk4::ToggleButton::with_label("Include Vault");
    let summary_label = gtk4::Label::new(Some("0 nodes · 0 edges"));
    summary_label.set_halign(gtk4::Align::End);
    summary_label.set_hexpand(true);
    summary_label.add_css_class("dim-label");
    controls_bar.append(&source_dropdown);
    controls_bar.append(&folder_dropdown);
    controls_bar.append(&include_vault_toggle);
    controls_bar.append(&summary_label);
    root.append(&controls_bar);

    let node_filter_entry = gtk4::SearchEntry::new();
    node_filter_entry.set_placeholder_text(Some("Filter graph nodes..."));
    root.append(&node_filter_entry);

    let notice_label = gtk4::Label::new(None);
    notice_label.set_halign(gtk4::Align::Start);
    notice_label.set_wrap(true);
    notice_label.add_css_class("typica-status-banner");
    notice_label.set_visible(false);
    root.append(&notice_label);

    let error_label = gtk4::Label::new(None);
    error_label.set_halign(gtk4::Align::Start);
    error_label.set_wrap(true);
    error_label.add_css_class("typica-status-banner");
    error_label.add_css_class("typica-status-error");
    error_label.set_visible(false);
    root.append(&error_label);

    let left_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
    let canvas = gtk4::DrawingArea::new();
    canvas.set_content_height(220);
    canvas.set_hexpand(true);
    left_pane.append(&canvas);

    let node_list = gtk4::ListBox::new();
    node_list.set_selection_mode(gtk4::SelectionMode::Single);
    let node_scroller = gtk4::ScrolledWindow::builder()
        .vexpand(true)
        .hexpand(true)
        .child(&node_list)
        .build();
    left_pane.append(&node_scroller);

    let right_pane = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    right_pane.set_width_request(300);
    right_pane.set_margin_start(10);
    let focused_title_label = gtk4::Label::new(Some("Select a node"));
    focused_title_label.set_halign(gtk4::Align::Start);
    focused_title_label.set_wrap(true);
    focused_title_label.add_css_class("title-4");
    let focused_meta_label = gtk4::Label::new(None);
    focused_meta_label.set_halign(gtk4::Align::Start);
    focused_meta_label.add_css_class("dim-label");
    let open_node_btn = gtk4::Button::with_label("Open in Editor");
    open_node_btn.add_css_class("suggested-action");
    open_node_btn.set_sensitive(false);

    let outgoing_header = gtk4::Label::new(Some("Outgoing Links"));
    outgoing_header.set_halign(gtk4::Align::Start);
    outgoing_header.add_css_class("heading");
    let outgoing_list = gtk4::ListBox::new();
    outgoing_list.set_selection_mode(gtk4::SelectionMode::None);
    let outgoing_scroller = gtk4::ScrolledWindow::builder()
        .vexpand(true)
        .child(&outgoing_list)
        .build();

    let incoming_header = gtk4::Label::new(Some("Backlinks"));
    incoming_header.set_halign(gtk4::Align::Start);
    incoming_header.add_css_class("heading");
    let incoming_list = gtk4::ListBox::new();
    incoming_list.set_selection_mode(gtk4::SelectionMode::None);
    let incoming_scroller = gtk4::ScrolledWindow::builder()
        .vexpand(true)
        .child(&incoming_list)
        .build();

    right_pane.append(&focused_title_label);
    right_pane.append(&focused_meta_label);
    right_pane.append(&open_node_btn);
    right_pane.append(&outgoing_header);
    right_pane.append(&outgoing_scroller);
    right_pane.append(&incoming_header);
    right_pane.append(&incoming_scroller);

    let paned = gtk4::Paned::new(gtk4::Orientation::Horizontal);
    paned.set_vexpand(true);
    paned.set_start_child(Some(&left_pane));
    paned.set_end_child(Some(&right_pane));
    paned.set_resize_start_child(true);
    paned.set_resize_end_child(false);
    root.append(&paned);

    toolbar.set_content(Some(&root));
    dialog.set_child(Some(&toolbar));

    let source_state = Rc::new(RefCell::new(GraphSource::Local));
    let selected_folder_id = Rc::new(RefCell::new(None::<String>));
    let visible_folders_state = Rc::new(RefCell::new(Vec::<GraphFolderChoice>::new()));
    let focused_node_id = Rc::new(RefCell::new(None::<String>));
    let sync_controls_guard = Rc::new(Cell::new(false));
    let canvas_render_data: Rc<RefCell<CanvasRenderData>> = Rc::new(RefCell::new((
        GraphSnapshot::default(),
        String::new(),
        None,
    )));
    let refresh_ui_cell: Rc<RefreshUiSlot> = Rc::new(RefCell::new(None));
    let resolve_item_cell: Rc<ResolveItemSlot> = Rc::new(RefCell::new(None));

    {
        let render_ref = canvas_render_data.clone();
        canvas.set_draw_func(move |_area, cr, width, height| {
            let w = width as f64;
            let h = height as f64;
            cr.set_source_rgba(0.11, 0.12, 0.15, 0.08);
            let _ = cr.paint();

            let (snap, query, focused) = render_ref.borrow().clone();
            let filtered = filter_graph_nodes(&snap, &query);
            if filtered.is_empty() {
                cr.set_source_rgba(0.5, 0.5, 0.5, 0.9);
                cr.set_font_size(12.0);
                cr.move_to(16.0, (h * 0.5).max(20.0));
                let _ = cr.show_text("No graph nodes match the current filter.");
                return;
            }
            let limited: Vec<&GraphNode> = filtered.into_iter().take(36).collect();
            let positions = graph_canvas_positions(&limited, w, h);
            let pos_map: HashMap<&str, (f64, f64)> = positions
                .iter()
                .map(|(id, x, y)| (id.as_str(), (*x, *y)))
                .collect();

            cr.set_source_rgba(0.45, 0.52, 0.65, 0.45);
            cr.set_line_width(1.4);
            for edge in &snap.edges {
                if let (Some(&(sx, sy)), Some(&(tx, ty))) = (
                    pos_map.get(edge.source.as_str()),
                    pos_map.get(edge.target.as_str()),
                ) {
                    cr.move_to(sx, sy);
                    cr.line_to(tx, ty);
                    let _ = cr.stroke();
                }
            }

            cr.set_font_size(11.0);
            for (node_id, x, y) in &positions {
                let is_focused = focused.as_deref() == Some(node_id.as_str());
                let node_opt = limited.iter().find(|n| &n.id == node_id).copied();
                let is_vault = node_opt.is_some_and(|n| n.from_vault);
                if is_focused {
                    cr.set_source_rgba(0.22, 0.56, 0.92, 0.95);
                } else if is_vault {
                    cr.set_source_rgba(0.84, 0.55, 0.18, 0.88);
                } else {
                    cr.set_source_rgba(0.32, 0.44, 0.58, 0.85);
                }
                let radius = if is_focused { 11.0 } else { 8.0 };
                cr.arc(*x, *y, radius, 0.0, TAU);
                let _ = cr.fill();

                if let Some(node) = node_opt {
                    let label = truncate_graph_label(&node.title, 18);
                    cr.set_source_rgba(0.18, 0.2, 0.24, 0.95);
                    cr.move_to(*x + radius + 4.0, *y + 4.0);
                    let _ = cr.show_text(&label);
                }
            }
        });
    }

    let refresh_ui: Rc<dyn Fn()> = {
        let ctx_ref = ctx.clone();
        let source_state = source_state.clone();
        let selected_folder_id = selected_folder_id.clone();
        let visible_folders_state = visible_folders_state.clone();
        let focused_node_id = focused_node_id.clone();
        let sync_guard = sync_controls_guard.clone();
        let canvas_render_data = canvas_render_data.clone();
        let source_weak = glib::object::ObjectExt::downgrade(&source_dropdown);
        let folder_weak = glib::object::ObjectExt::downgrade(&folder_dropdown);
        let vault_weak = glib::object::ObjectExt::downgrade(&include_vault_toggle);
        let refresh_weak_btn = glib::object::ObjectExt::downgrade(&refresh_btn);
        let summary_weak = glib::object::ObjectExt::downgrade(&summary_label);
        let filter_weak = glib::object::ObjectExt::downgrade(&node_filter_entry);
        let notice_weak = glib::object::ObjectExt::downgrade(&notice_label);
        let error_weak = glib::object::ObjectExt::downgrade(&error_label);
        let canvas_weak = glib::object::ObjectExt::downgrade(&canvas);
        let node_list_weak = glib::object::ObjectExt::downgrade(&node_list);
        let focused_title_weak = glib::object::ObjectExt::downgrade(&focused_title_label);
        let focused_meta_weak = glib::object::ObjectExt::downgrade(&focused_meta_label);
        let open_btn_weak = glib::object::ObjectExt::downgrade(&open_node_btn);
        let outgoing_list_weak = glib::object::ObjectExt::downgrade(&outgoing_list);
        let incoming_list_weak = glib::object::ObjectExt::downgrade(&incoming_list);
        let refresh_weak_cb = Rc::downgrade(&refresh_ui_cell);
        let resolve_weak_cb = Rc::downgrade(&resolve_item_cell);

        Rc::new(move || {
            let (
                Some(source_dropdown),
                Some(folder_dropdown),
                Some(include_vault_toggle),
                Some(refresh_btn),
                Some(summary_label),
                Some(filter_entry),
                Some(notice_label),
                Some(error_label),
                Some(canvas),
                Some(node_list),
                Some(focused_title_label),
                Some(focused_meta_label),
                Some(open_node_btn),
                Some(outgoing_list),
                Some(incoming_list),
            ) = (
                source_weak.upgrade(),
                folder_weak.upgrade(),
                vault_weak.upgrade(),
                refresh_weak_btn.upgrade(),
                summary_weak.upgrade(),
                filter_weak.upgrade(),
                notice_weak.upgrade(),
                error_weak.upgrade(),
                canvas_weak.upgrade(),
                node_list_weak.upgrade(),
                focused_title_weak.upgrade(),
                focused_meta_weak.upgrade(),
                open_btn_weak.upgrade(),
                outgoing_list_weak.upgrade(),
                incoming_list_weak.upgrade(),
            )
            else {
                return;
            };

            let snap = ctx_ref.borrow().snapshot_graph();
            let current_source = *source_state.borrow();
            let choices =
                visible_folder_choices(&snap.folders, current_source, snap.vault_unlocked);
            *visible_folders_state.borrow_mut() = choices.clone();

            sync_guard.set(true);
            source_dropdown.set_selected(current_source.as_index());
            source_dropdown.set_sensitive(!snap.is_app_locked && !snap.is_loading);
            source_dropdown.set_tooltip_text(Some(if snap.is_signed_in_or_configured {
                "Select Local SQLite or Remote Server graph source"
            } else {
                "Sync is not configured; Remote Server falls back to Local SQLite"
            }));

            let labels: Vec<&str> = choices.iter().map(|c| c.label.as_str()).collect();
            let model = gtk4::StringList::new(&labels);
            folder_dropdown.set_model(Some(&model));
            let active_folder = selected_folder_id.borrow().clone();
            let folder_idx = choices
                .iter()
                .position(|c| c.id == active_folder)
                .unwrap_or(0);
            if folder_idx == 0 && active_folder.is_some() {
                *selected_folder_id.borrow_mut() = None;
            }
            folder_dropdown.set_selected(folder_idx as u32);
            folder_dropdown.set_sensitive(!snap.is_app_locked && !snap.is_loading);

            let allow_vault_toggle = !current_source.is_remote() && snap.vault_unlocked;
            include_vault_toggle.set_visible(allow_vault_toggle);
            include_vault_toggle.set_sensitive(allow_vault_toggle && !snap.is_loading);
            if !allow_vault_toggle && include_vault_toggle.is_active() {
                include_vault_toggle.set_active(false);
            }
            sync_guard.set(false);

            refresh_btn.set_sensitive(!snap.is_app_locked && !snap.is_loading);
            refresh_btn.set_label(if snap.is_loading {
                "Loading..."
            } else {
                "Refresh"
            });

            let mut source_parts = vec![if snap.is_remote { "Remote" } else { "Local" }];
            if snap.includes_vault {
                source_parts.push("Vault");
            }
            if snap.degraded_fallback {
                source_parts.push("Fallback");
            }
            summary_label.set_text(&format!(
                "{} nodes · {} edges ({})",
                snap.snapshot.nodes.len(),
                snap.snapshot.edges.len(),
                source_parts.join(" · ")
            ));

            let fallback_notice = if snap.notice.is_some() {
                None
            } else if snap.degraded_fallback {
                Some("Showing degraded local fallback graph.")
            } else if !snap.is_signed_in_or_configured && current_source.is_remote() {
                Some("Sync is not configured — remote graph unavailable.")
            } else {
                None
            };
            if let Some(ref notice) = snap.notice {
                notice_label.set_text(notice);
                notice_label.set_visible(true);
            } else if let Some(msg) = fallback_notice {
                notice_label.set_text(msg);
                notice_label.set_visible(true);
            } else {
                notice_label.set_text("");
                notice_label.set_visible(false);
            }

            if let Some(ref err) = snap.error_message {
                error_label.set_text(err);
                error_label.set_visible(true);
            } else {
                error_label.set_text("");
                error_label.set_visible(false);
            }

            let query = filter_entry.text().to_string();
            let filtered = filter_graph_nodes(&snap.snapshot, &query);

            let current_focus = focused_node_id.borrow().clone();
            let effective_focus = current_focus
                .filter(|id| snap.snapshot.nodes.iter().any(|n| &n.id == id))
                .or_else(|| filtered.first().map(|n| n.id.clone()));
            *focused_node_id.borrow_mut() = effective_focus.clone();

            *canvas_render_data.borrow_mut() =
                (snap.snapshot.clone(), query, effective_focus.clone());
            canvas.queue_draw();

            clear_list_box(&node_list);
            for node in &filtered {
                let row_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
                row_box.add_css_class("typica-item-row");
                let title_lbl = gtk4::Label::new(Some(if node.title.trim().is_empty() {
                    "Untitled"
                } else {
                    node.title.as_str()
                }));
                title_lbl.set_halign(gtk4::Align::Start);
                title_lbl.set_hexpand(true);
                let badge = gtk4::Label::new(Some(&node_badge_text(node)));
                badge.add_css_class("dim-label");
                row_box.append(&title_lbl);
                row_box.append(&badge);

                let row = gtk4::ListBoxRow::new();
                row.set_widget_name(&node.id);
                row.set_child(Some(&row_box));
                node_list.append(&row);
                if effective_focus.as_deref() == Some(node.id.as_str()) {
                    node_list.select_row(Some(&row));
                }
            }

            clear_list_box(&outgoing_list);
            clear_list_box(&incoming_list);
            let focused_node = effective_focus
                .as_deref()
                .and_then(|fid| snap.snapshot.nodes.iter().find(|n| n.id == fid));
            if let Some(node) = focused_node {
                focused_title_label.set_text(if node.title.trim().is_empty() {
                    "Untitled"
                } else {
                    &node.title
                });
                focused_meta_label.set_text(&node_badge_text(node));
                let is_resolving = snap.resolving_item_id.is_some();
                open_node_btn.set_sensitive(!snap.is_app_locked && !is_resolving);
                open_node_btn.set_label(
                    if snap.resolving_item_id.as_deref() == Some(node.id.as_str()) {
                        "Syncing & Opening..."
                    } else {
                        "Open in Editor"
                    },
                );

                let (outgoing, incoming) = connected_edges(&snap.snapshot, &node.id);
                for (edge, target_node) in outgoing {
                    let row_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                    row_box.add_css_class("typica-item-row");
                    let target_title = target_node
                        .map(|n| n.title.as_str())
                        .unwrap_or(edge.target.as_str());
                    let lbl =
                        gtk4::Label::new(Some(&format!("→ {} [{}]", target_title, edge.link_type)));
                    lbl.set_halign(gtk4::Align::Start);
                    lbl.set_hexpand(true);
                    let focus_btn = gtk4::Button::with_label("Open");
                    let target_id = edge.target.clone();
                    let in_snap = target_node.is_some();
                    let focused_ref = focused_node_id.clone();
                    let refresh_inner = refresh_weak_cb.clone();
                    let resolve_inner = resolve_weak_cb.clone();
                    focus_btn.connect_clicked(move |_| {
                        if in_snap {
                            *focused_ref.borrow_mut() = Some(target_id.clone());
                            invoke_refresh_ui(&refresh_inner);
                        } else if let Some(cell) = resolve_inner.upgrade() {
                            let cb = cell.borrow().as_ref().map(Rc::clone);
                            if let Some(func) = cb {
                                func(target_id.clone());
                            }
                        }
                    });
                    row_box.append(&lbl);
                    row_box.append(&focus_btn);
                    let row = gtk4::ListBoxRow::new();
                    row.set_child(Some(&row_box));
                    outgoing_list.append(&row);
                }

                for (edge, source_node) in incoming {
                    let row_box = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                    row_box.add_css_class("typica-item-row");
                    let source_title = source_node
                        .map(|n| n.title.as_str())
                        .unwrap_or(edge.source.as_str());
                    let lbl =
                        gtk4::Label::new(Some(&format!("← {} [{}]", source_title, edge.link_type)));
                    lbl.set_halign(gtk4::Align::Start);
                    lbl.set_hexpand(true);
                    let focus_btn = gtk4::Button::with_label("Focus");
                    let source_id = edge.source.clone();
                    let focused_ref = focused_node_id.clone();
                    let refresh_inner = refresh_weak_cb.clone();
                    focus_btn.connect_clicked(move |_| {
                        *focused_ref.borrow_mut() = Some(source_id.clone());
                        invoke_refresh_ui(&refresh_inner);
                    });
                    row_box.append(&lbl);
                    row_box.append(&focus_btn);
                    let row = gtk4::ListBoxRow::new();
                    row.set_child(Some(&row_box));
                    incoming_list.append(&row);
                }
            } else {
                focused_title_label.set_text("Select a node");
                focused_meta_label.set_text("");
                open_node_btn.set_sensitive(false);
                open_node_btn.set_label("Open in Editor");
            }
        })
    };

    *refresh_ui_cell.borrow_mut() = Some(refresh_ui.clone());

    let trigger_load: Rc<dyn Fn()> = {
        let ctx_ref = ctx.clone();
        let source_state = source_state.clone();
        let selected_folder_id = selected_folder_id.clone();
        let include_vault_weak = glib::object::ObjectExt::downgrade(&include_vault_toggle);
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        Rc::new(move || {
            let prefer_remote = source_state.borrow().is_remote();
            let folder = selected_folder_id.borrow().clone();
            let include_vault =
                !prefer_remote && include_vault_weak.upgrade().is_some_and(|b| b.is_active());
            let runner_res = {
                let mut guard = ctx_ref.borrow_mut();
                guard.begin_graph_load(folder.as_deref(), include_vault, prefer_remote)
            };
            invoke_refresh_ui(&refresh_weak);
            let Ok(runner) = runner_res else {
                return;
            };
            let ticket = runner.ticket().clone();
            let handle = ctx_ref.borrow().tokio_handle();
            let (tx, rx) = tokio::sync::oneshot::channel();
            handle.spawn(async move {
                let res = runner.run().await;
                let _ = tx.send((ticket, res));
            });
            let ctx_done = ctx_ref.clone();
            let refresh_done = refresh_weak.clone();
            glib::MainContext::default().spawn_local(async move {
                if let Ok((ticket, res)) = rx.await {
                    if let Ok(mut guard) = ctx_done.try_borrow_mut() {
                        guard.finish_graph_load(&ticket, res);
                    }
                    invoke_refresh_ui(&refresh_done);
                }
            });
        })
    };

    let trigger_resolve_item: Rc<dyn Fn(String)> = {
        let ctx_ref = ctx.clone();
        let dialog_weak = glib::object::ObjectExt::downgrade(&dialog);
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        let on_opened = on_item_opened.clone();
        Rc::new(move |item_id: String| {
            let runner_res = {
                let mut guard = ctx_ref.borrow_mut();
                guard.clear_graph_error();
                guard.begin_resolve_graph_item(&item_id)
            };
            invoke_refresh_ui(&refresh_weak);
            let Ok(runner) = runner_res else {
                return;
            };
            let ticket = runner.ticket().clone();
            let handle = ctx_ref.borrow().tokio_handle();
            let (tx, rx) = tokio::sync::oneshot::channel();
            handle.spawn(async move {
                let res = runner.run().await;
                let _ = tx.send((ticket, res));
            });
            let ctx_done = ctx_ref.clone();
            let dialog_done = dialog_weak.clone();
            let refresh_done = refresh_weak.clone();
            let on_opened_done = on_opened.clone();
            glib::MainContext::default().spawn_local(async move {
                if let Ok((ticket, res)) = rx.await {
                    let opened = if let Ok(mut guard) = ctx_done.try_borrow_mut() {
                        guard
                            .finish_resolve_graph_item(&ticket, res)
                            .unwrap_or(false)
                    } else {
                        false
                    };
                    if opened {
                        if let Some(d) = dialog_done.upgrade() {
                            d.close();
                        }
                        on_opened_done();
                    } else {
                        invoke_refresh_ui(&refresh_done);
                    }
                }
            });
        })
    };

    *resolve_item_cell.borrow_mut() = Some(trigger_resolve_item.clone());

    {
        let sync_guard = sync_controls_guard.clone();
        let source_state = source_state.clone();
        let trigger_load = trigger_load.clone();
        source_dropdown.connect_selected_notify(move |dd| {
            if sync_guard.get() {
                return;
            }
            *source_state.borrow_mut() = GraphSource::from_index(dd.selected() as usize);
            trigger_load();
        });
    }

    {
        let sync_guard = sync_controls_guard.clone();
        let visible_folders = visible_folders_state.clone();
        let selected_folder = selected_folder_id.clone();
        let trigger_load = trigger_load.clone();
        folder_dropdown.connect_selected_notify(move |dd| {
            if sync_guard.get() {
                return;
            }
            let idx = dd.selected() as usize;
            let next_id = visible_folders.borrow().get(idx).and_then(|c| c.id.clone());
            *selected_folder.borrow_mut() = next_id;
            trigger_load();
        });
    }

    {
        let sync_guard = sync_controls_guard.clone();
        let trigger_load = trigger_load.clone();
        include_vault_toggle.connect_toggled(move |_| {
            if sync_guard.get() {
                return;
            }
            trigger_load();
        });
    }

    {
        let trigger_load = trigger_load.clone();
        refresh_btn.connect_clicked(move |_| {
            trigger_load();
        });
    }

    {
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        node_filter_entry.connect_search_changed(move |_| {
            invoke_refresh_ui(&refresh_weak);
        });
    }

    {
        let focused_ref = focused_node_id.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        node_list.connect_row_activated(move |_list, row| {
            let id = row.widget_name().to_string();
            *focused_ref.borrow_mut() = Some(id);
            invoke_refresh_ui(&refresh_weak);
        });
    }

    {
        let render_ref = canvas_render_data.clone();
        let focused_ref = focused_node_id.clone();
        let refresh_weak = Rc::downgrade(&refresh_ui_cell);
        let canvas_weak = glib::object::ObjectExt::downgrade(&canvas);
        let click = gtk4::GestureClick::new();
        click.connect_pressed(move |_gesture, _n_press, click_x, click_y| {
            let Some(area) = canvas_weak.upgrade() else {
                return;
            };
            let w = area.width() as f64;
            let h = area.height() as f64;
            let (snap, query, _) = render_ref.borrow().clone();
            let filtered = filter_graph_nodes(&snap, &query);
            let limited: Vec<&GraphNode> = filtered.into_iter().take(36).collect();
            let positions = graph_canvas_positions(&limited, w, h);
            let mut closest: Option<(String, f64)> = None;
            for (id, nx, ny) in positions {
                let dx = nx - click_x;
                let dy = ny - click_y;
                let dist_sq = dx * dx + dy * dy;
                if dist_sq <= 22.0 * 22.0
                    && closest.as_ref().is_none_or(|(_, best)| dist_sq < *best)
                {
                    closest = Some((id, dist_sq));
                }
            }
            if let Some((hit_id, _)) = closest {
                *focused_ref.borrow_mut() = Some(hit_id);
                invoke_refresh_ui(&refresh_weak);
            }
        });
        canvas.add_controller(click);
    }

    {
        let focused_ref = focused_node_id.clone();
        let trigger_resolve = trigger_resolve_item.clone();
        open_node_btn.connect_clicked(move |_| {
            let node_id = focused_ref.borrow().clone();
            if let Some(id) = node_id {
                trigger_resolve(id);
            }
        });
    }

    let clear_rendered_ui: Rc<dyn Fn()> = {
        let refresh_cell = refresh_ui_cell.clone();
        let resolve_cell = resolve_item_cell.clone();
        let render_data = canvas_render_data.clone();
        let focused_ref = focused_node_id.clone();
        let visible_folders = visible_folders_state.clone();
        let selected_folder = selected_folder_id.clone();
        let canvas_weak = glib::object::ObjectExt::downgrade(&canvas);
        let node_list_weak = glib::object::ObjectExt::downgrade(&node_list);
        let outgoing_weak = glib::object::ObjectExt::downgrade(&outgoing_list);
        let incoming_weak = glib::object::ObjectExt::downgrade(&incoming_list);
        let summary_weak = glib::object::ObjectExt::downgrade(&summary_label);
        let notice_weak = glib::object::ObjectExt::downgrade(&notice_label);
        let error_weak = glib::object::ObjectExt::downgrade(&error_label);
        let focused_title_weak = glib::object::ObjectExt::downgrade(&focused_title_label);
        let focused_meta_weak = glib::object::ObjectExt::downgrade(&focused_meta_label);
        let open_btn_weak = glib::object::ObjectExt::downgrade(&open_node_btn);
        let filter_weak = glib::object::ObjectExt::downgrade(&node_filter_entry);
        Rc::new(move || {
            *refresh_cell.borrow_mut() = None;
            *resolve_cell.borrow_mut() = None;
            *render_data.borrow_mut() = (GraphSnapshot::default(), String::new(), None);
            *focused_ref.borrow_mut() = None;
            visible_folders.borrow_mut().clear();
            *selected_folder.borrow_mut() = None;
            if let Some(area) = canvas_weak.upgrade() {
                area.queue_draw();
            }
            if let Some(list) = node_list_weak.upgrade() {
                clear_list_box(&list);
            }
            if let Some(list) = outgoing_weak.upgrade() {
                clear_list_box(&list);
            }
            if let Some(list) = incoming_weak.upgrade() {
                clear_list_box(&list);
            }
            if let Some(lbl) = summary_weak.upgrade() {
                lbl.set_text("0 nodes · 0 edges");
            }
            if let Some(lbl) = notice_weak.upgrade() {
                lbl.set_text("");
                lbl.set_visible(false);
            }
            if let Some(lbl) = error_weak.upgrade() {
                lbl.set_text("");
                lbl.set_visible(false);
            }
            if let Some(lbl) = focused_title_weak.upgrade() {
                lbl.set_text("Select a node");
            }
            if let Some(lbl) = focused_meta_weak.upgrade() {
                lbl.set_text("");
            }
            if let Some(btn) = open_btn_weak.upgrade() {
                btn.set_sensitive(false);
            }
            if let Some(entry) = filter_weak.upgrade() {
                entry.set_text("");
            }
        })
    };

    let handle = KnowledgeGraphHandle::default();
    {
        let dialog_weak = glib::object::ObjectExt::downgrade(&dialog);
        let clear_ui = clear_rendered_ui.clone();
        *handle.close_and_clear.borrow_mut() = Some(Rc::new(move || {
            clear_ui();
            if let Some(d) = dialog_weak.upgrade() {
                d.close();
            }
        }));
    }

    {
        let ctx_ref = ctx;
        let handle_slot_weak = Rc::downgrade(&handle.close_and_clear);
        let clear_ui = clear_rendered_ui;
        dialog.connect_closed(move |_| {
            if let Some(slot) = handle_slot_weak.upgrade() {
                *slot.borrow_mut() = None;
            }
            clear_ui();
            if let Ok(mut guard) = ctx_ref.try_borrow_mut() {
                guard.cancel_graph_load();
                guard.cancel_graph_resolve();
                guard.clear_graph_error();
                guard.close_graph_dialog_state();
            }
        });
    }

    invoke_refresh_ui(&Rc::downgrade(&refresh_ui_cell));
    dialog.present(Some(parent));
    trigger_load();
    handle
}

#[cfg(test)]
mod tests {
    use super::*;
    use typica_model::{ItemKind, LinkType};

    fn sample_nodes() -> Vec<GraphNode> {
        vec![
            GraphNode {
                id: "n1".to_string(),
                title: "Architecture".to_string(),
                kind: ItemKind::Markdown,
                folder_id: Some("f1".to_string()),
                pinned: false,
                updated_at: 10,
                from_vault: false,
            },
            GraphNode {
                id: "n2".to_string(),
                title: "Vault Secret".to_string(),
                kind: ItemKind::Markdown,
                folder_id: Some("vf1".to_string()),
                pinned: false,
                updated_at: 20,
                from_vault: true,
            },
        ]
    }

    #[test]
    fn visible_folder_choices_hides_vault_folders_when_remote_or_locked() {
        let folders = vec![
            GraphFolderChoice {
                id: Some("f1".to_string()),
                label: "Folder: Notes".to_string(),
                is_vault: false,
            },
            GraphFolderChoice {
                id: Some("vf1".to_string()),
                label: "Vault: Secrets".to_string(),
                is_vault: true,
            },
        ];

        let local_unlocked = visible_folder_choices(&folders, GraphSource::Local, true);
        assert_eq!(local_unlocked.len(), 3);

        let local_locked = visible_folder_choices(&folders, GraphSource::Local, false);
        assert_eq!(local_locked.len(), 2);
        assert!(local_locked.iter().all(|c| !c.is_vault));

        let remote_unlocked = visible_folder_choices(&folders, GraphSource::Remote, true);
        assert_eq!(remote_unlocked.len(), 2);
        assert!(remote_unlocked.iter().all(|c| !c.is_vault));
    }

    #[test]
    fn filter_graph_nodes_edges_and_canvas_layout_work() {
        let nodes = sample_nodes();
        let snapshot = GraphSnapshot {
            nodes: nodes.clone(),
            edges: vec![GraphEdge {
                source: "n1".to_string(),
                target: "n2".to_string(),
                link_type: LinkType::Reference,
                context_snippet: None,
            }],
        };

        let filtered = filter_graph_nodes(&snapshot, "arch");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].id, "n1");

        let (out, inc) = connected_edges(&snapshot, "n1");
        assert_eq!(out.len(), 1);
        assert!(inc.is_empty());

        let node_refs: Vec<&GraphNode> = snapshot.nodes.iter().collect();
        let pos = graph_canvas_positions(&node_refs, 400.0, 220.0);
        assert_eq!(pos.len(), 2);
        assert_eq!(node_badge_text(&nodes[0]), "markdown");
        assert_eq!(node_badge_text(&nodes[1]), "markdown · Vault");
        assert_eq!(truncate_graph_label("Alpha Beta Gamma", 8), "Alpha B…");
    }

    #[test]
    fn knowledge_graph_handle_close_and_clear_is_one_shot_and_disarmable() {
        let count = Rc::new(Cell::new(0usize));
        let handle = KnowledgeGraphHandle::default();
        {
            let count_ref = count.clone();
            *handle.close_and_clear.borrow_mut() = Some(Rc::new(move || {
                count_ref.set(count_ref.get() + 1);
            }));
        }
        handle.close_and_clear();
        handle.close_and_clear();
        assert_eq!(count.get(), 1);

        let disarmed = KnowledgeGraphHandle::default();
        {
            let count_ref = count.clone();
            *disarmed.close_and_clear.borrow_mut() = Some(Rc::new(move || {
                count_ref.set(count_ref.get() + 1);
            }));
        }
        let slot_weak = Rc::downgrade(&disarmed.close_and_clear);
        if let Some(slot) = slot_weak.upgrade() {
            *slot.borrow_mut() = None;
        }
        disarmed.close_and_clear();
        assert_eq!(count.get(), 1);
    }
}
