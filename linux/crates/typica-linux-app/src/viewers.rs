use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use crate::editor::{apply_buffer_edits_undoable, buffer_selection_char_range};
use gtk4::gdk;
use gtk4::gdk_pixbuf;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;
use typica_linux_core::{
    FilePreviewKind, FileViewerModel, HtmlBlockKind, HtmlViewerModel, ImageViewerModel,
    ItemViewDetail, JsonTreeModel, JsonTreeNode, JsonValueKind, JsonlFilterOperator,
    JsonlTableModel, JsonlViewportRow, LinkViewerModel, MediaViewerModel, TextBufferEdit,
    XmlTreeModel, XmlTreeNode,
};
use typica_model::{EncryptionMode, ItemKind};

#[derive(Debug, Clone)]
pub struct TreeRowData {
    pub id: String,
    pub label: String,
    pub detail: String,
    pub children: Vec<TreeRowData>,
}

impl TreeRowData {
    pub fn from_json_node(node: &JsonTreeNode) -> Self {
        let kind_badge = match node.value_kind {
            JsonValueKind::Object => "object",
            JsonValueKind::Array => "array",
            JsonValueKind::String => "string",
            JsonValueKind::Number => "number",
            JsonValueKind::Bool => "bool",
            JsonValueKind::Null => "null",
        };
        Self {
            id: node.id.clone(),
            label: node.key.clone(),
            detail: format!("{} ({kind_badge})", node.summary),
            children: node.children.iter().map(Self::from_json_node).collect(),
        }
    }

    pub fn from_xml_node(node: &XmlTreeNode) -> Self {
        let attrs = if node.attributes.is_empty() {
            String::new()
        } else {
            let pairs: Vec<String> = node
                .attributes
                .iter()
                .map(|(k, v)| format!("{k}=\"{v}\""))
                .collect();
            format!(" [{}]", pairs.join(" "))
        };
        let detail = if node.text.is_empty() {
            format!("{} children", node.children.len())
        } else {
            node.text.clone()
        };
        Self {
            id: node.id.clone(),
            label: format!("<{}>{attrs}", node.tag),
            detail,
            children: node.children.iter().map(Self::from_xml_node).collect(),
        }
    }
}

pub fn build_tree_list_store(nodes: &[TreeRowData]) -> gio::ListStore {
    let store = gio::ListStore::new::<glib::BoxedAnyObject>();
    for node in nodes {
        store.append(&glib::BoxedAnyObject::new(node.clone()));
    }
    store
}

pub fn build_jsonl_row_store(rows: &[JsonlViewportRow]) -> gio::ListStore {
    let store = gio::ListStore::new::<glib::BoxedAnyObject>();
    for row in rows {
        store.append(&glib::BoxedAnyObject::new(row.clone()));
    }
    store
}

pub fn build_csv_row_store(headers: &[String], rows: &[Vec<String>]) -> gio::ListStore {
    let store = gio::ListStore::new::<glib::BoxedAnyObject>();
    for (idx, row) in rows.iter().enumerate() {
        let mut cells = BTreeMap::new();
        for (col_idx, h) in headers.iter().enumerate() {
            cells.insert(h.clone(), row.get(col_idx).cloned().unwrap_or_default());
        }
        store.append(&glib::BoxedAnyObject::new(JsonlViewportRow {
            row_index: idx + 1,
            raw_json: String::new(),
            cells,
        }));
    }
    store
}

fn load_texture_from_bytes(bytes: &[u8]) -> Option<gdk::Texture> {
    if let Ok(tex) = gdk::Texture::from_bytes(&glib::Bytes::from(bytes)) {
        return Some(tex);
    }
    let loader = gdk_pixbuf::PixbufLoader::new();
    loader.write(bytes).ok()?;
    loader.close().ok()?;
    let pixbuf = loader.pixbuf()?;
    Some(gdk::Texture::for_pixbuf(&pixbuf))
}

fn build_tree_column_view() -> gtk4::ColumnView {
    let view = gtk4::ColumnView::new(None::<gtk4::SingleSelection>);
    view.set_show_column_separators(true);
    view.set_show_row_separators(true);

    let key_factory = gtk4::SignalListItemFactory::new();
    key_factory.connect_setup(|_, obj| {
        if let Some(item) = obj.downcast_ref::<gtk4::ListItem>() {
            let expander = gtk4::TreeExpander::new();
            let label = gtk4::Label::new(None);
            label.set_halign(gtk4::Align::Start);
            expander.set_child(Some(&label));
            item.set_child(Some(&expander));
        }
    });
    key_factory.connect_bind(|_, obj| {
        if let Some(item) = obj.downcast_ref::<gtk4::ListItem>()
            && let Some(row) = item.item().and_downcast::<gtk4::TreeListRow>()
            && let Some(expander) = item.child().and_downcast::<gtk4::TreeExpander>()
        {
            expander.set_list_row(Some(&row));
            if let Some(boxed) = row.item().and_downcast::<glib::BoxedAnyObject>()
                && let Ok(data) = boxed.try_borrow::<TreeRowData>()
                && let Some(label) = expander.child().and_downcast::<gtk4::Label>()
            {
                label.set_text(&data.label);
                label.set_tooltip_text(Some(&data.id));
            }
        }
    });
    let key_col = gtk4::ColumnViewColumn::new(Some("Key / Tag"), Some(key_factory));
    key_col.set_resizable(true);
    key_col.set_fixed_width(240);
    view.append_column(&key_col);

    let val_factory = gtk4::SignalListItemFactory::new();
    val_factory.connect_setup(|_, obj| {
        if let Some(item) = obj.downcast_ref::<gtk4::ListItem>() {
            let label = gtk4::Label::new(None);
            label.set_halign(gtk4::Align::Start);
            label.set_selectable(true);
            item.set_child(Some(&label));
        }
    });
    val_factory.connect_bind(|_, obj| {
        if let Some(item) = obj.downcast_ref::<gtk4::ListItem>()
            && let Some(row) = item.item().and_downcast::<gtk4::TreeListRow>()
            && let Some(boxed) = row.item().and_downcast::<glib::BoxedAnyObject>()
            && let Ok(data) = boxed.try_borrow::<TreeRowData>()
            && let Some(label) = item.child().and_downcast::<gtk4::Label>()
        {
            label.set_text(&data.detail);
        }
    });
    let val_col = gtk4::ColumnViewColumn::new(Some("Value / Summary"), Some(val_factory));
    val_col.set_expand(true);
    val_col.set_resizable(true);
    view.append_column(&val_col);

    view
}

fn attach_tree_rows(column_view: &gtk4::ColumnView, roots: &[TreeRowData], autoexpand: bool) {
    let root_store = build_tree_list_store(roots);
    let tree_model = gtk4::TreeListModel::new(root_store, false, autoexpand, |obj| {
        let boxed = obj.downcast_ref::<glib::BoxedAnyObject>()?;
        let data = boxed.try_borrow::<TreeRowData>().ok()?;
        if data.children.is_empty() {
            None
        } else {
            Some(build_tree_list_store(&data.children).upcast())
        }
    });
    let selection = gtk4::SingleSelection::new(Some(tree_model));
    selection.set_autoselect(false);
    column_view.set_model(Some(&selection));
}

fn clear_column_view_columns(view: &gtk4::ColumnView) {
    let cols = view.columns();
    while cols.n_items() > 0 {
        if let Some(obj) = cols.item(0)
            && let Ok(col) = obj.downcast::<gtk4::ColumnViewColumn>()
        {
            view.remove_column(&col);
        } else {
            break;
        }
    }
}

fn populate_table_column_view(
    view: &gtk4::ColumnView,
    columns: &[String],
    rows: &[JsonlViewportRow],
) {
    clear_column_view_columns(view);

    let idx_factory = gtk4::SignalListItemFactory::new();
    idx_factory.connect_setup(|_, obj| {
        if let Some(item) = obj.downcast_ref::<gtk4::ListItem>() {
            let lbl = gtk4::Label::new(None);
            lbl.set_halign(gtk4::Align::End);
            lbl.add_css_class("dim-label");
            item.set_child(Some(&lbl));
        }
    });
    idx_factory.connect_bind(|_, obj| {
        if let Some(item) = obj.downcast_ref::<gtk4::ListItem>()
            && let Some(boxed) = item.item().and_downcast::<glib::BoxedAnyObject>()
            && let Ok(row) = boxed.try_borrow::<JsonlViewportRow>()
            && let Some(lbl) = item.child().and_downcast::<gtk4::Label>()
        {
            lbl.set_text(&row.row_index.to_string());
        }
    });
    let idx_col = gtk4::ColumnViewColumn::new(Some("#"), Some(idx_factory));
    idx_col.set_fixed_width(56);
    view.append_column(&idx_col);

    for col_name in columns {
        let key = col_name.clone();
        let factory = gtk4::SignalListItemFactory::new();
        factory.connect_setup(|_, obj| {
            if let Some(item) = obj.downcast_ref::<gtk4::ListItem>() {
                let lbl = gtk4::Label::new(None);
                lbl.set_halign(gtk4::Align::Start);
                lbl.set_selectable(true);
                item.set_child(Some(&lbl));
            }
        });
        factory.connect_bind(move |_, obj| {
            if let Some(item) = obj.downcast_ref::<gtk4::ListItem>()
                && let Some(boxed) = item.item().and_downcast::<glib::BoxedAnyObject>()
                && let Ok(row) = boxed.try_borrow::<JsonlViewportRow>()
                && let Some(lbl) = item.child().and_downcast::<gtk4::Label>()
            {
                lbl.set_text(row.cells.get(&key).map(String::as_str).unwrap_or(""));
            }
        });
        let col = gtk4::ColumnViewColumn::new(Some(col_name), Some(factory));
        col.set_resizable(true);
        col.set_fixed_width(160);
        view.append_column(&col);
    }

    let store = build_jsonl_row_store(rows);
    let selection = gtk4::SingleSelection::new(Some(store));
    selection.set_autoselect(false);
    view.set_model(Some(&selection));
}

#[derive(Clone)]
pub struct ViewerBlobCallbacks {
    pub on_fetch_blob: Rc<dyn Fn(String, bool)>,
    pub on_fetch_thumbnail: Rc<dyn Fn(String)>,
    pub on_upload_thumbnail: Rc<dyn Fn(String, Vec<u8>, String)>,
}

fn infer_image_mime_from_path(path: &str) -> &'static str {
    match std::path::Path::new(path.trim())
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("svg") => "image/svg+xml",
        _ => "image/webp",
    }
}

type SelectionChangedCallback = Rc<dyn Fn(usize, usize)>;
type SelectionChangedSlot = Rc<RefCell<Option<SelectionChangedCallback>>>;

pub struct MultiFormatViewerPane {
    root: gtk4::Stack,
    sync_guard: Rc<Cell<bool>>,
    blob_callbacks: Rc<RefCell<Option<ViewerBlobCallbacks>>>,
    on_selection_changed: SelectionChangedSlot,
    json_pane: JsonPaneWidgets,
    xml_pane: XmlPaneWidgets,
    jsonl_pane: JsonlPaneWidgets,
    html_pane: HtmlPaneWidgets,
    link_pane: LinkPaneWidgets,
    image_pane: ImagePaneWidgets,
    media_pane: MediaPaneWidgets,
    file_pane: FilePaneWidgets,
}

struct JsonPaneWidgets {
    model: Rc<RefCell<JsonTreeModel>>,
    tree_view: gtk4::ColumnView,
    source_view: gtk4::TextView,
    source_buffer: gtk4::TextBuffer,
    query_result_label: gtk4::Label,
    status_label: gtk4::Label,
    mode_stack: gtk4::Stack,
}

struct XmlPaneWidgets {
    model: Rc<RefCell<XmlTreeModel>>,
    tree_view: gtk4::ColumnView,
    source_view: gtk4::TextView,
    source_buffer: gtk4::TextBuffer,
    xpath_result_label: gtk4::Label,
    status_label: gtk4::Label,
    svg_picture: gtk4::Picture,
    mode_stack: gtk4::Stack,
}

struct JsonlPaneWidgets {
    model: Rc<RefCell<JsonlTableModel>>,
    table_view: gtk4::ColumnView,
    source_view: gtk4::TextView,
    source_buffer: gtk4::TextBuffer,
    filter_field_entry: gtk4::Entry,
    filter_val_entry: gtk4::Entry,
    page_label: gtk4::Label,
    stats_label: gtk4::Label,
    mode_stack: gtk4::Stack,
}

struct HtmlPaneWidgets {
    model: Rc<RefCell<HtmlViewerModel>>,
    preview_buffer: gtk4::TextBuffer,
    source_view: gtk4::TextView,
    split_source_view: gtk4::TextView,
    source_buffer: gtk4::TextBuffer,
    safety_label: gtk4::Label,
    mode_stack: gtk4::Stack,
}

struct LinkPaneWidgets {
    model: Rc<RefCell<LinkViewerModel>>,
    url_entry: gtk4::Entry,
    site_label: gtk4::Label,
    desc_label: gtk4::Label,
    tags_label: gtk4::Label,
    links_label: gtk4::Label,
    notes_buffer: gtk4::TextBuffer,
    snapshot_buffer: gtk4::TextBuffer,
    raw_buffer: gtk4::TextBuffer,
}

struct ImagePaneWidgets {
    model: Rc<RefCell<ImageViewerModel>>,
    active_sha256: Rc<RefCell<Option<String>>>,
    active_is_e2ee: Rc<Cell<bool>>,
    cached_bytes: Rc<RefCell<Option<Vec<u8>>>>,
    has_full_blob: Rc<Cell<bool>>,
    picture: gtk4::Picture,
    zoom_label: gtk4::Label,
    blob_status_label: gtk4::Label,
    fetch_blob_btn: gtk4::Button,
    fetch_thumb_btn: gtk4::Button,
    upload_thumb_btn: gtk4::Button,
    thumb_path_entry: gtk4::Entry,
    caption_entry: gtk4::Entry,
    alt_entry: gtk4::Entry,
    ocr_buffer: gtk4::TextBuffer,
    base_size: Rc<Cell<(i32, i32)>>,
}

struct MediaPaneWidgets {
    model: Rc<RefCell<MediaViewerModel>>,
    active_sha256: Rc<RefCell<Option<String>>>,
    active_is_e2ee: Rc<Cell<bool>>,
    info_label: gtk4::Label,
    blob_status_label: gtk4::Label,
    poster_picture: gtk4::Picture,
    fetch_blob_btn: gtk4::Button,
    fetch_poster_btn: gtk4::Button,
    upload_poster_btn: gtk4::Button,
    poster_path_entry: gtk4::Entry,
    segments_list: gtk4::ListBox,
    transcript_buffer: gtk4::TextBuffer,
    notes_buffer: gtk4::TextBuffer,
}

struct FilePaneWidgets {
    model: Rc<RefCell<FileViewerModel>>,
    active_sha256: Rc<RefCell<Option<String>>>,
    active_is_e2ee: Rc<Cell<bool>>,
    header_label: gtk4::Label,
    blob_status_label: gtk4::Label,
    thumb_picture: gtk4::Picture,
    fetch_blob_btn: gtk4::Button,
    fetch_thumb_btn: gtk4::Button,
    upload_thumb_btn: gtk4::Button,
    thumb_path_entry: gtk4::Entry,
    csv_view: gtk4::ColumnView,
    text_buffer: gtk4::TextBuffer,
    notes_buffer: gtk4::TextBuffer,
    preview_stack: gtk4::Stack,
}

impl MultiFormatViewerPane {
    pub fn new<F: Fn(String) + 'static>(
        markdown_editor_widget: &impl IsA<gtk4::Widget>,
        on_content_changed: F,
    ) -> Rc<Self> {
        let root = gtk4::Stack::new();
        root.set_vexpand(true);
        root.set_hexpand(true);
        root.add_named(markdown_editor_widget, Some("editor"));

        let sync_guard = Rc::new(Cell::new(false));
        let blob_callbacks: Rc<RefCell<Option<ViewerBlobCallbacks>>> = Rc::new(RefCell::new(None));
        let on_selection_changed: SelectionChangedSlot = Rc::new(RefCell::new(None));
        let on_content_changed: Rc<dyn Fn(String)> = Rc::new(on_content_changed);

        let (json_root, json_pane) = Self::build_json_pane(&sync_guard, &on_content_changed);
        let (xml_root, xml_pane) = Self::build_xml_pane(&sync_guard, &on_content_changed);
        let (jsonl_root, jsonl_pane) = Self::build_jsonl_pane(&sync_guard, &on_content_changed);
        let (html_root, html_pane) = Self::build_html_pane(&sync_guard, &on_content_changed);
        Self::attach_source_selection_tracking(
            &json_pane.source_buffer,
            &sync_guard,
            &on_selection_changed,
        );
        Self::attach_source_selection_tracking(
            &xml_pane.source_buffer,
            &sync_guard,
            &on_selection_changed,
        );
        Self::attach_source_selection_tracking(
            &jsonl_pane.source_buffer,
            &sync_guard,
            &on_selection_changed,
        );
        Self::attach_source_selection_tracking(
            &html_pane.source_buffer,
            &sync_guard,
            &on_selection_changed,
        );
        let (link_root, link_pane) = Self::build_link_pane(&sync_guard, &on_content_changed);
        let (image_root, image_pane) =
            Self::build_image_pane(&sync_guard, &on_content_changed, &blob_callbacks);
        let (media_root, media_pane) =
            Self::build_media_pane(&sync_guard, &on_content_changed, &blob_callbacks);
        let (file_root, file_pane) =
            Self::build_file_pane(&sync_guard, &on_content_changed, &blob_callbacks);

        root.add_named(&json_root, Some("json"));
        root.add_named(&xml_root, Some("xml"));
        root.add_named(&jsonl_root, Some("jsonl"));
        root.add_named(&html_root, Some("html"));
        root.add_named(&link_root, Some("link"));
        root.add_named(&image_root, Some("image"));
        root.add_named(&media_root, Some("media"));
        root.add_named(&file_root, Some("file"));

        Rc::new(Self {
            root,
            sync_guard,
            blob_callbacks,
            on_selection_changed,
            json_pane,
            xml_pane,
            jsonl_pane,
            html_pane,
            link_pane,
            image_pane,
            media_pane,
            file_pane,
        })
    }

    pub fn set_blob_callbacks(&self, callbacks: ViewerBlobCallbacks) {
        *self.blob_callbacks.borrow_mut() = Some(callbacks);
    }

    pub fn connect_source_selection_changed<F: Fn(usize, usize) + 'static>(&self, callback: F) {
        *self.on_selection_changed.borrow_mut() = Some(Rc::new(callback));
    }

    fn attach_source_selection_tracking(
        buffer: &gtk4::TextBuffer,
        sync_guard: &Rc<Cell<bool>>,
        on_selection_changed: &SelectionChangedSlot,
    ) {
        let guard_flag = sync_guard.clone();
        let cb_slot = on_selection_changed.clone();
        buffer.connect_mark_set(move |buf, _iter, mark| {
            if guard_flag.get() {
                return;
            }
            if matches!(mark.name().as_deref(), Some("insert" | "selection_bound"))
                && let Some(cb) = cb_slot.borrow().as_ref().cloned()
            {
                let (cursor_char, sel_len) = buffer_selection_char_range(buf);
                cb(cursor_char, sel_len);
            }
        });
    }

    pub fn apply_fetched_thumbnail(&self, sha256: &str, bytes: Option<&[u8]>) {
        if self.image_pane.active_sha256.borrow().as_deref() == Some(sha256) {
            match bytes {
                Some(raw) => {
                    if !self.image_pane.has_full_blob.get()
                        && let Some(tex) = load_texture_from_bytes(raw)
                    {
                        let w = tex.width();
                        let h = tex.height();
                        self.image_pane.base_size.set((w, h));
                        self.image_pane.picture.set_paintable(Some(&tex));
                        self.image_pane
                            .picture
                            .set_size_request(w.min(720), h.min(480));
                    }
                    self.image_pane
                        .blob_status_label
                        .set_text(&format!("Thumbnail loaded ({} bytes).", raw.len()));
                }
                None => {
                    self.image_pane
                        .blob_status_label
                        .set_text("No remote thumbnail found.");
                }
            }
        }
        if self.media_pane.active_sha256.borrow().as_deref() == Some(sha256) {
            match bytes {
                Some(raw) => {
                    if let Some(tex) = load_texture_from_bytes(raw) {
                        self.media_pane.poster_picture.set_paintable(Some(&tex));
                        self.media_pane.poster_picture.set_visible(true);
                    }
                    self.media_pane
                        .blob_status_label
                        .set_text(&format!("Poster loaded ({} bytes).", raw.len()));
                }
                None => {
                    self.media_pane
                        .poster_picture
                        .set_paintable(None::<&gdk::Paintable>);
                    self.media_pane.poster_picture.set_visible(false);
                    self.media_pane
                        .blob_status_label
                        .set_text("No remote poster found.");
                }
            }
        }
        if self.file_pane.active_sha256.borrow().as_deref() == Some(sha256) {
            match bytes {
                Some(raw) => {
                    if let Some(tex) = load_texture_from_bytes(raw) {
                        self.file_pane.thumb_picture.set_paintable(Some(&tex));
                        self.file_pane.thumb_picture.set_visible(true);
                    }
                    self.file_pane
                        .blob_status_label
                        .set_text(&format!("Thumbnail loaded ({} bytes).", raw.len()));
                }
                None => {
                    self.file_pane
                        .thumb_picture
                        .set_paintable(None::<&gdk::Paintable>);
                    self.file_pane.thumb_picture.set_visible(false);
                    self.file_pane
                        .blob_status_label
                        .set_text("No remote thumbnail found.");
                }
            }
        }
    }

    pub fn set_blob_action_status(&self, sha256: &str, message: &str) {
        if self.image_pane.active_sha256.borrow().as_deref() == Some(sha256) {
            self.image_pane.blob_status_label.set_text(message);
        }
        if self.media_pane.active_sha256.borrow().as_deref() == Some(sha256) {
            self.media_pane.blob_status_label.set_text(message);
        }
        if self.file_pane.active_sha256.borrow().as_deref() == Some(sha256) {
            self.file_pane.blob_status_label.set_text(message);
        }
    }

    pub fn apply_fetched_blob(
        &self,
        detail: &ItemViewDetail,
        content_override: &str,
        sha256: &str,
        bytes: &[u8],
        is_cached: bool,
    ) {
        if detail.decryption_locked || detail.item.blob_sha256.as_deref() != Some(sha256) {
            return;
        }
        self.sync_guard.set(true);
        match detail.item.kind {
            ItemKind::Image
                if self.image_pane.active_sha256.borrow().as_deref() == Some(sha256) =>
            {
                self.apply_image_blob(Some(sha256), Some(bytes), is_cached);
            }
            ItemKind::Audio | ItemKind::Video
                if self.media_pane.active_sha256.borrow().as_deref() == Some(sha256) =>
            {
                let model = self.media_pane.model.borrow();
                self.apply_media_blob(detail, &model, Some(bytes), is_cached);
            }
            ItemKind::File if self.file_pane.active_sha256.borrow().as_deref() == Some(sha256) => {
                self.apply_file_blob(detail, content_override, Some(bytes), is_cached, false);
            }
            _ => {}
        }
        self.sync_guard.set(false);
    }

    pub fn widget(&self) -> &gtk4::Stack {
        &self.root
    }

    pub fn active_source_view_and_buffer(
        &self,
        kind: ItemKind,
    ) -> Option<(gtk4::TextView, gtk4::TextBuffer)> {
        match kind {
            ItemKind::Json => Some((
                self.json_pane.source_view.clone(),
                self.json_pane.source_buffer.clone(),
            )),
            ItemKind::Xml => Some((
                self.xml_pane.source_view.clone(),
                self.xml_pane.source_buffer.clone(),
            )),
            ItemKind::Jsonl => Some((
                self.jsonl_pane.source_view.clone(),
                self.jsonl_pane.source_buffer.clone(),
            )),
            ItemKind::Html => {
                let view =
                    if self.html_pane.mode_stack.visible_child_name().as_deref() == Some("split") {
                        self.html_pane.split_source_view.clone()
                    } else {
                        self.html_pane.source_view.clone()
                    };
                Some((view, self.html_pane.source_buffer.clone()))
            }
            _ => None,
        }
    }

    pub fn reveal_source_for_find(&self, kind: ItemKind) {
        match kind {
            ItemKind::Json => self.json_pane.mode_stack.set_visible_child_name("source"),
            ItemKind::Xml => self.xml_pane.mode_stack.set_visible_child_name("source"),
            ItemKind::Jsonl => self.jsonl_pane.mode_stack.set_visible_child_name("source"),
            ItemKind::Html => {
                let current = self.html_pane.mode_stack.visible_child_name();
                if current.as_deref() != Some("source") && current.as_deref() != Some("split") {
                    self.html_pane.mode_stack.set_visible_child_name("source");
                }
            }
            _ => {}
        }
    }

    pub fn update_source_text(
        &self,
        kind: ItemKind,
        text: &str,
        mime_type: &str,
        edits: &[TextBufferEdit],
    ) {
        self.sync_guard.set(true);
        match kind {
            ItemKind::Json => {
                apply_buffer_edits_undoable(&self.json_pane.source_buffer, edits, text);
                self.refresh_json_derived(text);
            }
            ItemKind::Xml => {
                apply_buffer_edits_undoable(&self.xml_pane.source_buffer, edits, text);
                self.refresh_xml_derived(text, mime_type);
            }
            ItemKind::Jsonl => {
                apply_buffer_edits_undoable(&self.jsonl_pane.source_buffer, edits, text);
                self.refresh_jsonl_derived(text);
            }
            ItemKind::Html => {
                apply_buffer_edits_undoable(&self.html_pane.source_buffer, edits, text);
                self.refresh_html_derived(text);
            }
            _ => {}
        }
        self.sync_guard.set(false);
    }

    pub fn load_item(
        &self,
        detail: Option<&ItemViewDetail>,
        content_override: &str,
        cached_blob: Option<&[u8]>,
    ) {
        let Some(detail) = detail else {
            self.root.set_visible_child_name("editor");
            return;
        };
        if detail.decryption_locked {
            self.root.set_visible_child_name("editor");
            return;
        }
        self.sync_guard.set(true);
        match detail.item.kind {
            ItemKind::Markdown | ItemKind::Plaintext => {
                self.root.set_visible_child_name("editor");
            }
            ItemKind::Json => {
                self.load_json(content_override);
                self.root.set_visible_child_name("json");
            }
            ItemKind::Xml => {
                self.load_xml(content_override, &detail.item.mime_type);
                self.root.set_visible_child_name("xml");
            }
            ItemKind::Jsonl => {
                self.load_jsonl(content_override);
                self.root.set_visible_child_name("jsonl");
            }
            ItemKind::Html => {
                self.load_html(content_override);
                self.root.set_visible_child_name("html");
            }
            ItemKind::Link => {
                let tag_names: Vec<String> = detail.tags.iter().map(|t| t.name.clone()).collect();
                self.load_link(content_override, &tag_names);
                self.root.set_visible_child_name("link");
            }
            ItemKind::Image => {
                self.load_image(
                    &detail.item.mime_type,
                    detail.item.blob_sha256.as_deref(),
                    content_override,
                    cached_blob,
                    detail.item.encryption_mode == EncryptionMode::E2eeV1,
                );
                self.root.set_visible_child_name("image");
            }
            ItemKind::Audio | ItemKind::Video => {
                self.load_media(detail, content_override, cached_blob);
                self.root.set_visible_child_name("media");
            }
            ItemKind::File => {
                self.load_file(detail, content_override, cached_blob);
                self.root.set_visible_child_name("file");
            }
        }
        self.sync_guard.set(false);
    }

    fn load_json(&self, text: &str) {
        self.json_pane.source_buffer.set_text(text);
        self.refresh_json_derived(text);
    }

    fn refresh_json_derived(&self, text: &str) {
        let mut model = self.json_pane.model.borrow_mut();
        model.load(text);
        let roots: Vec<TreeRowData> = model
            .roots
            .iter()
            .map(TreeRowData::from_json_node)
            .collect();
        attach_tree_rows(&self.json_pane.tree_view, &roots, false);
        if let Some(err) = &model.validation_error {
            self.json_pane
                .status_label
                .set_text(&format!("Invalid JSON: {err}"));
        } else {
            self.json_pane.status_label.set_text("Valid JSON");
        }
        self.json_pane.query_result_label.set_text(
            model
                .jsonpath_error
                .as_deref()
                .unwrap_or(&model.jsonpath_result),
        );
    }

    fn load_xml(&self, text: &str, mime_type: &str) {
        self.xml_pane.source_buffer.set_text(text);
        self.refresh_xml_derived(text, mime_type);
    }

    fn refresh_xml_derived(&self, text: &str, mime_type: &str) {
        let mut model = self.xml_pane.model.borrow_mut();
        model.load(text, mime_type);
        let roots = model
            .root
            .as_ref()
            .map(|r| vec![TreeRowData::from_xml_node(r)])
            .unwrap_or_default();
        attach_tree_rows(&self.xml_pane.tree_view, &roots, false);
        if let Some(err) = &model.parse_error {
            self.xml_pane
                .status_label
                .set_text(&format!("XML error: {err}"));
        } else if model.is_svg {
            self.xml_pane.status_label.set_text("Valid SVG/XML");
        } else {
            self.xml_pane.status_label.set_text("Valid XML");
        }
        if !model.is_svg && self.xml_pane.mode_stack.visible_child_name().as_deref() == Some("svg")
        {
            self.xml_pane.mode_stack.set_visible_child_name("tree");
        }
        if let Some(svg) = &model.sanitized_svg
            && let Some(tex) = load_texture_from_bytes(svg.as_bytes())
        {
            self.xml_pane.svg_picture.set_paintable(Some(&tex));
        } else {
            self.xml_pane
                .svg_picture
                .set_paintable(None::<&gdk::Paintable>);
        }
        let res_text = if let Some(err) = &model.xpath_error {
            err.clone()
        } else {
            model.xpath_results.join("\n")
        };
        self.xml_pane.xpath_result_label.set_text(&res_text);
    }

    fn load_jsonl(&self, text: &str) {
        self.jsonl_pane.filter_field_entry.set_text("");
        self.jsonl_pane.filter_val_entry.set_text("");
        self.jsonl_pane.source_buffer.set_text(text);
        self.refresh_jsonl_derived(text);
    }

    fn refresh_jsonl_derived(&self, text: &str) {
        let mut model = self.jsonl_pane.model.borrow_mut();
        model.load_inline(text);
        Self::refresh_jsonl_widgets(&model, &self.jsonl_pane);
    }

    fn refresh_jsonl_widgets(model: &JsonlTableModel, pane: &JsonlPaneWidgets) {
        let cols = model.displayed_columns();
        populate_table_column_view(&pane.table_view, &cols, &model.rows);
        pane.page_label.set_text(&format!(
            "Page {} / {}",
            model.current_page(),
            model.total_pages()
        ));
        pane.stats_label.set_text(&format!(
            "{} rows ({} matched, {} index checkpoints)",
            model.total_rows,
            model.matched_rows,
            model.index_checkpoint_count()
        ));
    }

    fn load_html(&self, text: &str) {
        self.html_pane.source_buffer.set_text(text);
        self.refresh_html_derived(text);
    }

    fn refresh_html_derived(&self, text: &str) {
        let mut model = self.html_pane.model.borrow_mut();
        model.load(text);
        self.html_pane.safety_label.set_text(&format!(
            "Sandboxed Preview (JS disabled; stripped {} tags, {} attrs)",
            model.stripped_elements, model.stripped_attributes
        ));
        Self::render_html_preview(&self.html_pane.preview_buffer, &model);
    }

    fn render_html_preview(buffer: &gtk4::TextBuffer, model: &HtmlViewerModel) {
        let table = buffer.tag_table();
        if table.lookup("html-h1").is_none() {
            let h1 = gtk4::TextTag::new(Some("html-h1"));
            h1.set_size_points(20.0);
            h1.set_weight(700);
            table.add(&h1);
            let h2 = gtk4::TextTag::new(Some("html-h2"));
            h2.set_size_points(16.0);
            h2.set_weight(700);
            table.add(&h2);
            let code = gtk4::TextTag::new(Some("html-code"));
            code.set_family(Some("monospace"));
            table.add(&code);
            let quote = gtk4::TextTag::new(Some("html-quote"));
            quote.set_left_margin(16);
            table.add(&quote);
        }

        buffer.set_text("");
        for (idx, block) in model.blocks.iter().enumerate() {
            if idx > 0 {
                let mut end = buffer.end_iter();
                buffer.insert(&mut end, "\n\n");
            }
            let start_offset = buffer.end_iter().offset();
            let prefix = match block.kind {
                HtmlBlockKind::ListItem => "• ",
                HtmlBlockKind::Quote => "│ ",
                _ => "",
            };
            let mut end = buffer.end_iter();
            buffer.insert(&mut end, &format!("{prefix}{}", block.text));
            let s_iter = buffer.iter_at_offset(start_offset);
            let e_iter = buffer.end_iter();
            let tag_name = match block.kind {
                HtmlBlockKind::Heading(1) => Some("html-h1"),
                HtmlBlockKind::Heading(_) => Some("html-h2"),
                HtmlBlockKind::Code => Some("html-code"),
                HtmlBlockKind::Quote => Some("html-quote"),
                _ => None,
            };
            if let Some(name) = tag_name
                && let Some(tag) = table.lookup(name)
            {
                buffer.apply_tag(&tag, &s_iter, &e_iter);
            }
        }
    }

    fn load_link(&self, content: &str, tags: &[String]) {
        let mut model = self.link_pane.model.borrow_mut();
        model.load(content, tags);
        self.link_pane.url_entry.set_text(&model.url);
        self.link_pane
            .site_label
            .set_text(if model.site_name.is_empty() {
                "Site: unknown"
            } else {
                &model.site_name
            });
        self.link_pane.desc_label.set_text(&model.description);
        self.link_pane.tags_label.set_text(&format!(
            "Tags: {}",
            if model.tags.is_empty() {
                "none".to_string()
            } else {
                model.tags.join(", ")
            }
        ));
        let linked_ids: Vec<String> = model
            .extracted_links
            .iter()
            .map(|l| l.target_id.clone())
            .collect();
        self.link_pane.links_label.set_text(&format!(
            "Extracted wiki/typica links: {}",
            if linked_ids.is_empty() {
                "none".to_string()
            } else {
                linked_ids.join(", ")
            }
        ));
        self.link_pane.notes_buffer.set_text(&model.notes);
        let snap = model.snapshot_preview_text();
        self.link_pane.snapshot_buffer.set_text(if snap.is_empty() {
            "No offline reader snapshot archived for this link."
        } else {
            &snap
        });
        self.link_pane
            .raw_buffer
            .set_text(&model.serialized_content_inline());
    }

    fn apply_image_blob(&self, sha256: Option<&str>, blob_bytes: Option<&[u8]>, is_cached: bool) {
        self.image_pane.has_full_blob.set(blob_bytes.is_some());
        *self.image_pane.cached_bytes.borrow_mut() = blob_bytes
            .filter(|b| is_cached || b.len() <= 32 * 1024 * 1024)
            .map(ToOwned::to_owned);
        if let Some(bytes) = blob_bytes {
            if let Some(tex) = load_texture_from_bytes(bytes) {
                let w = tex.width();
                let h = tex.height();
                self.image_pane.base_size.set((w, h));
                self.image_pane.picture.set_paintable(Some(&tex));
                self.image_pane
                    .picture
                    .set_size_request(w.min(720), h.min(480));
                let msg = if is_cached {
                    format!("Cached locally ({} bytes)", bytes.len())
                } else {
                    format!("Fetched ({} bytes, exceeds cache limit)", bytes.len())
                };
                self.image_pane.blob_status_label.set_text(&msg);
            } else {
                self.image_pane.base_size.set((0, 0));
                self.image_pane
                    .picture
                    .set_paintable(None::<&gdk::Paintable>);
                self.image_pane.picture.set_size_request(-1, 160);
                let msg = if is_cached {
                    format!(
                        "Cached locally ({} bytes; preview unavailable)",
                        bytes.len()
                    )
                } else {
                    format!(
                        "Fetched ({} bytes, exceeds cache limit; preview unavailable)",
                        bytes.len()
                    )
                };
                self.image_pane.blob_status_label.set_text(&msg);
            }
        } else {
            self.image_pane.base_size.set((0, 0));
            self.image_pane
                .picture
                .set_paintable(None::<&gdk::Paintable>);
            self.image_pane.picture.set_size_request(-1, 160);
            if let Some(sha) = sha256 {
                let short = &sha[..sha.len().min(12)];
                self.image_pane
                    .blob_status_label
                    .set_text(&format!("Remote blob {short} (not cached)"));
            } else {
                self.image_pane
                    .blob_status_label
                    .set_text("No binary blob attached");
            }
        }
    }

    fn load_image(
        &self,
        mime_type: &str,
        sha256: Option<&str>,
        content_inline: &str,
        cached_blob: Option<&[u8]>,
        is_e2ee: bool,
    ) {
        *self.image_pane.active_sha256.borrow_mut() = sha256.map(str::to_string);
        self.image_pane.active_is_e2ee.set(is_e2ee);
        let has_sha = sha256.is_some();
        let can_upload_thumb = has_sha && !is_e2ee;
        self.image_pane.fetch_blob_btn.set_sensitive(has_sha);
        self.image_pane.fetch_thumb_btn.set_sensitive(has_sha);
        self.image_pane
            .upload_thumb_btn
            .set_sensitive(can_upload_thumb);
        self.image_pane
            .thumb_path_entry
            .set_sensitive(can_upload_thumb);
        self.image_pane
            .upload_thumb_btn
            .set_tooltip_text(if is_e2ee {
                Some("Thumbnails cannot be uploaded unencrypted for e2ee_v1 vault items")
            } else {
                None
            });

        let mut model = self.image_pane.model.borrow_mut();
        model.load(mime_type, sha256, content_inline);
        model.reset_zoom();
        self.image_pane.caption_entry.set_text(&model.caption);
        self.image_pane.alt_entry.set_text(&model.alt_text);
        self.image_pane.ocr_buffer.set_text(&model.ocr_text);
        self.image_pane.zoom_label.set_text("100%");
        self.apply_image_blob(sha256, cached_blob, true);
    }

    fn apply_media_blob(
        &self,
        detail: &ItemViewDetail,
        model: &MediaViewerModel,
        blob_bytes: Option<&[u8]>,
        is_cached: bool,
    ) {
        let kind_name = if detail.item.kind == ItemKind::Audio {
            "Audio"
        } else {
            "Video"
        };
        let source_desc = if let Some(bytes) = blob_bytes {
            if is_cached {
                format!("Local cached blob ({} bytes)", bytes.len())
            } else {
                format!("Fetched uncached blob ({} bytes)", bytes.len())
            }
        } else if let Some(url) = &model.source_url {
            url.clone()
        } else {
            "No remote stream URL".to_string()
        };
        self.media_pane.info_label.set_text(&format!(
            "{kind_name} | Source: {source_desc} | Duration: {}",
            MediaViewerModel::format_timestamp(model.duration_seconds)
        ));
        if let Some(sha) = detail.item.blob_sha256.as_deref() {
            let short = &sha[..sha.len().min(12)];
            if let Some(bytes) = blob_bytes {
                let msg = if is_cached {
                    format!("Blob {short} cached ({} bytes)", bytes.len())
                } else {
                    format!(
                        "Blob {short} fetched ({} bytes, exceeds cache limit)",
                        bytes.len()
                    )
                };
                self.media_pane.blob_status_label.set_text(&msg);
            } else {
                self.media_pane
                    .blob_status_label
                    .set_text(&format!("Remote media blob {short} (not cached)"));
            }
        } else {
            self.media_pane
                .blob_status_label
                .set_text("No media blob attached");
        }
    }

    fn load_media(
        &self,
        detail: &ItemViewDetail,
        content_inline: &str,
        cached_blob: Option<&[u8]>,
    ) {
        let sha_opt = detail.item.blob_sha256.as_deref();
        *self.media_pane.active_sha256.borrow_mut() = sha_opt.map(str::to_string);
        let is_e2ee = detail.item.encryption_mode == EncryptionMode::E2eeV1;
        self.media_pane.active_is_e2ee.set(is_e2ee);
        let has_sha = sha_opt.is_some();
        let can_upload_poster = has_sha && !is_e2ee;
        self.media_pane.fetch_blob_btn.set_sensitive(has_sha);
        self.media_pane.fetch_poster_btn.set_sensitive(has_sha);
        self.media_pane
            .upload_poster_btn
            .set_sensitive(can_upload_poster);
        self.media_pane
            .poster_path_entry
            .set_sensitive(can_upload_poster);
        self.media_pane
            .upload_poster_btn
            .set_tooltip_text(if is_e2ee {
                Some("Posters cannot be uploaded unencrypted for e2ee_v1 vault items")
            } else {
                None
            });
        self.media_pane
            .poster_picture
            .set_paintable(None::<&gdk::Paintable>);
        self.media_pane.poster_picture.set_visible(false);

        let mut model = self.media_pane.model.borrow_mut();
        model.load(content_inline);
        self.apply_media_blob(detail, &model, cached_blob, true);
        self.media_pane
            .transcript_buffer
            .set_text(&model.transcript_text);
        self.media_pane.notes_buffer.set_text(&model.notes_text);
        Self::refresh_media_segments(&self.media_pane.segments_list, &model);
    }

    fn refresh_media_segments(list: &gtk4::ListBox, model: &MediaViewerModel) {
        while let Some(child) = list.first_child() {
            list.remove(&child);
        }
        for seg in &model.segments {
            let lbl =
                gtk4::Label::new(Some(&format!("[{}] {}", seg.formatted_timestamp, seg.text)));
            lbl.set_halign(gtk4::Align::Start);
            let row = gtk4::ListBoxRow::new();
            row.set_widget_name(&format!("{}", seg.timestamp_seconds));
            row.set_child(Some(&lbl));
            list.append(&row);
        }
    }

    fn apply_file_blob(
        &self,
        detail: &ItemViewDetail,
        content_inline: &str,
        blob_bytes: Option<&[u8]>,
        is_cached: bool,
        set_notes: bool,
    ) {
        let mut model = self.file_pane.model.borrow_mut();
        model.load(
            &detail.item.title,
            &detail.item.mime_type,
            detail.item.byte_size,
            content_inline,
            blob_bytes,
        );
        self.file_pane.header_label.set_text(&format!(
            "{} | {} | {} bytes",
            model.filename, model.mime_type, model.byte_size
        ));
        if let Some(sha) = detail.item.blob_sha256.as_deref() {
            let short = &sha[..sha.len().min(12)];
            if let Some(bytes) = blob_bytes {
                let msg = if is_cached {
                    format!("Blob {short} cached ({} bytes)", bytes.len())
                } else {
                    format!(
                        "Blob {short} fetched ({} bytes, exceeds cache limit)",
                        bytes.len()
                    )
                };
                self.file_pane.blob_status_label.set_text(&msg);
            } else {
                self.file_pane
                    .blob_status_label
                    .set_text(&format!("Remote file blob {short} (not cached)"));
            }
        } else {
            self.file_pane
                .blob_status_label
                .set_text("No file blob attached");
        }
        if set_notes {
            self.file_pane.notes_buffer.set_text(&model.notes_text);
        }
        match model.preview_kind {
            FilePreviewKind::Csv => {
                if let Some(csv) = &model.csv_data {
                    let row_store = build_csv_row_store(&csv.headers, &csv.rows);
                    let mut rows_vec = Vec::new();
                    for idx in 0..row_store.n_items() {
                        if let Some(boxed) =
                            row_store.item(idx).and_downcast::<glib::BoxedAnyObject>()
                            && let Ok(r) = boxed.try_borrow::<JsonlViewportRow>()
                        {
                            rows_vec.push(r.clone());
                        }
                    }
                    populate_table_column_view(&self.file_pane.csv_view, &csv.headers, &rows_vec);
                }
                self.file_pane.preview_stack.set_visible_child_name("csv");
            }
            FilePreviewKind::Text => {
                self.file_pane
                    .text_buffer
                    .set_text(model.text_preview.as_deref().unwrap_or(""));
                self.file_pane.preview_stack.set_visible_child_name("text");
            }
            FilePreviewKind::Pdf | FilePreviewKind::Binary => {
                let kind_msg = if model.preview_kind == FilePreviewKind::Pdf {
                    "PDF document stored locally/in R2. Edit notes below."
                } else {
                    "Binary file stored locally/in R2. Edit notes below."
                };
                self.file_pane.text_buffer.set_text(kind_msg);
                self.file_pane.preview_stack.set_visible_child_name("text");
            }
        }
    }

    fn load_file(&self, detail: &ItemViewDetail, content_inline: &str, cached_blob: Option<&[u8]>) {
        let sha_opt = detail.item.blob_sha256.as_deref();
        *self.file_pane.active_sha256.borrow_mut() = sha_opt.map(str::to_string);
        let is_e2ee = detail.item.encryption_mode == EncryptionMode::E2eeV1;
        self.file_pane.active_is_e2ee.set(is_e2ee);
        let has_sha = sha_opt.is_some();
        let can_upload_thumb = has_sha && !is_e2ee;
        self.file_pane.fetch_blob_btn.set_sensitive(has_sha);
        self.file_pane.fetch_thumb_btn.set_sensitive(has_sha);
        self.file_pane
            .upload_thumb_btn
            .set_sensitive(can_upload_thumb);
        self.file_pane
            .thumb_path_entry
            .set_sensitive(can_upload_thumb);
        self.file_pane
            .upload_thumb_btn
            .set_tooltip_text(if is_e2ee {
                Some("Thumbnails cannot be uploaded unencrypted for e2ee_v1 vault items")
            } else {
                None
            });
        self.file_pane
            .thumb_picture
            .set_paintable(None::<&gdk::Paintable>);
        self.file_pane.thumb_picture.set_visible(false);
        self.apply_file_blob(detail, content_inline, cached_blob, true, true);
    }

    fn build_json_pane(
        sync_guard: &Rc<Cell<bool>>,
        on_content_changed: &Rc<dyn Fn(String)>,
    ) -> (gtk4::Box, JsonPaneWidgets) {
        let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        let toolbar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let tree_btn = gtk4::Button::with_label("Tree");
        let source_btn = gtk4::Button::with_label("Source");
        let format_btn = gtk4::Button::with_label("Format");
        let expand_btn = gtk4::Button::with_label("Expand All");
        let status_label = gtk4::Label::new(Some("Valid JSON"));
        status_label.set_halign(gtk4::Align::End);
        status_label.set_hexpand(true);
        toolbar.append(&tree_btn);
        toolbar.append(&source_btn);
        toolbar.append(&format_btn);
        toolbar.append(&expand_btn);
        toolbar.append(&status_label);

        let query_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let query_entry = gtk4::Entry::new();
        query_entry.set_placeholder_text(Some("JSONPath query (e.g. $.items[*])"));
        query_entry.set_text("$");
        query_entry.set_hexpand(true);
        let query_btn = gtk4::Button::with_label("Run JSONPath");
        query_bar.append(&query_entry);
        query_bar.append(&query_btn);

        let query_result_label = gtk4::Label::new(None);
        query_result_label.set_halign(gtk4::Align::Start);
        query_result_label.set_wrap(true);
        query_result_label.set_selectable(true);
        query_result_label.add_css_class("typica-viewer-card");

        let tree_view = build_tree_column_view();
        let tree_scroller = gtk4::ScrolledWindow::builder()
            .vexpand(true)
            .hexpand(true)
            .child(&tree_view)
            .build();

        let source_view = gtk4::TextView::new();
        source_view.add_css_class("typica-mono-editor");
        let source_buffer = source_view.buffer();
        let source_scroller = gtk4::ScrolledWindow::builder()
            .vexpand(true)
            .hexpand(true)
            .child(&source_view)
            .build();

        let mode_stack = gtk4::Stack::new();
        mode_stack.set_vexpand(true);
        mode_stack.add_named(&tree_scroller, Some("tree"));
        mode_stack.add_named(&source_scroller, Some("source"));
        mode_stack.set_visible_child_name("tree");

        root.append(&toolbar);
        root.append(&query_bar);
        root.append(&query_result_label);
        root.append(&mode_stack);

        let model = Rc::new(RefCell::new(JsonTreeModel::default()));
        {
            let stack_ref = mode_stack.clone();
            tree_btn.connect_clicked(move |_| stack_ref.set_visible_child_name("tree"));
        }
        {
            let stack_ref = mode_stack.clone();
            source_btn.connect_clicked(move |_| stack_ref.set_visible_child_name("source"));
        }
        {
            let tv_ref = tree_view.clone();
            let model_ref = model.clone();
            expand_btn.connect_clicked(move |_| {
                let roots: Vec<TreeRowData> = model_ref
                    .borrow()
                    .roots
                    .iter()
                    .map(TreeRowData::from_json_node)
                    .collect();
                attach_tree_rows(&tv_ref, &roots, true);
            });
        }
        {
            let model_ref = model.clone();
            let buf_ref = source_buffer.clone();
            let status_ref = status_label.clone();
            format_btn.connect_clicked(move |_| {
                let text = buf_ref
                    .text(&buf_ref.start_iter(), &buf_ref.end_iter(), false)
                    .to_string();
                let formatted = {
                    let mut guard = model_ref.borrow_mut();
                    guard.format_source(&text, true)
                };
                if let Some(pretty) = formatted {
                    buf_ref.set_text(&pretty);
                    status_ref.set_text("Formatted JSON");
                }
            });
        }
        {
            let model_ref = model.clone();
            let buf_ref = source_buffer.clone();
            let q_entry = query_entry.clone();
            let q_res = query_result_label.clone();
            query_btn.connect_clicked(move |_| {
                let text = buf_ref
                    .text(&buf_ref.start_iter(), &buf_ref.end_iter(), false)
                    .to_string();
                let out = {
                    let mut guard = model_ref.borrow_mut();
                    guard.jsonpath_query = q_entry.text().to_string();
                    guard.evaluate_query(&text);
                    guard
                        .jsonpath_error
                        .clone()
                        .unwrap_or_else(|| guard.jsonpath_result.clone())
                };
                q_res.set_text(&out);
            });
        }
        {
            let guard_flag = sync_guard.clone();
            let cb = on_content_changed.clone();
            let model_ref = model.clone();
            let tv_ref = tree_view.clone();
            let status_ref = status_label.clone();
            source_buffer.connect_changed(move |buf| {
                if guard_flag.get() {
                    return;
                }
                let text = buf
                    .text(&buf.start_iter(), &buf.end_iter(), false)
                    .to_string();
                {
                    let mut m = model_ref.borrow_mut();
                    m.load(&text);
                    let roots: Vec<TreeRowData> =
                        m.roots.iter().map(TreeRowData::from_json_node).collect();
                    attach_tree_rows(&tv_ref, &roots, false);
                    if let Some(err) = &m.validation_error {
                        status_ref.set_text(&format!("Invalid JSON: {err}"));
                    } else {
                        status_ref.set_text("Valid JSON");
                    }
                }
                cb(text);
            });
        }

        let pane = JsonPaneWidgets {
            model,
            tree_view,
            source_view,
            source_buffer,
            query_result_label,
            status_label,
            mode_stack,
        };
        (root, pane)
    }

    fn build_xml_pane(
        sync_guard: &Rc<Cell<bool>>,
        on_content_changed: &Rc<dyn Fn(String)>,
    ) -> (gtk4::Box, XmlPaneWidgets) {
        let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        let toolbar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let tree_btn = gtk4::Button::with_label("Tree");
        let source_btn = gtk4::Button::with_label("Source");
        let svg_btn = gtk4::Button::with_label("SVG Preview");
        let status_label = gtk4::Label::new(Some("Valid XML"));
        status_label.set_halign(gtk4::Align::End);
        status_label.set_hexpand(true);
        toolbar.append(&tree_btn);
        toolbar.append(&source_btn);
        toolbar.append(&svg_btn);
        toolbar.append(&status_label);

        let query_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let xpath_entry = gtk4::Entry::new();
        xpath_entry.set_placeholder_text(Some("XPath query (e.g. //item[@id])"));
        xpath_entry.set_text("//*");
        xpath_entry.set_hexpand(true);
        let xpath_btn = gtk4::Button::with_label("Run XPath");
        query_bar.append(&xpath_entry);
        query_bar.append(&xpath_btn);

        let xpath_result_label = gtk4::Label::new(None);
        xpath_result_label.set_halign(gtk4::Align::Start);
        xpath_result_label.set_wrap(true);
        xpath_result_label.add_css_class("typica-viewer-card");

        let tree_view = build_tree_column_view();
        let tree_scroller = gtk4::ScrolledWindow::builder()
            .vexpand(true)
            .hexpand(true)
            .child(&tree_view)
            .build();

        let source_view = gtk4::TextView::new();
        source_view.add_css_class("typica-mono-editor");
        let source_buffer = source_view.buffer();
        let source_scroller = gtk4::ScrolledWindow::builder()
            .vexpand(true)
            .hexpand(true)
            .child(&source_view)
            .build();

        let svg_picture = gtk4::Picture::new();
        svg_picture.set_can_shrink(true);
        svg_picture.set_content_fit(gtk4::ContentFit::Contain);
        let svg_scroller = gtk4::ScrolledWindow::builder()
            .vexpand(true)
            .hexpand(true)
            .child(&svg_picture)
            .build();

        let mode_stack = gtk4::Stack::new();
        mode_stack.set_vexpand(true);
        mode_stack.add_named(&tree_scroller, Some("tree"));
        mode_stack.add_named(&source_scroller, Some("source"));
        mode_stack.add_named(&svg_scroller, Some("svg"));
        mode_stack.set_visible_child_name("tree");

        root.append(&toolbar);
        root.append(&query_bar);
        root.append(&xpath_result_label);
        root.append(&mode_stack);

        let model = Rc::new(RefCell::new(XmlTreeModel::default()));
        {
            let stack_ref = mode_stack.clone();
            tree_btn.connect_clicked(move |_| stack_ref.set_visible_child_name("tree"));
        }
        {
            let stack_ref = mode_stack.clone();
            source_btn.connect_clicked(move |_| stack_ref.set_visible_child_name("source"));
        }
        {
            let stack_ref = mode_stack.clone();
            svg_btn.connect_clicked(move |_| stack_ref.set_visible_child_name("svg"));
        }
        {
            let model_ref = model.clone();
            let buf_ref = source_buffer.clone();
            let x_entry = xpath_entry.clone();
            let x_res = xpath_result_label.clone();
            xpath_btn.connect_clicked(move |_| {
                let text = buf_ref
                    .text(&buf_ref.start_iter(), &buf_ref.end_iter(), false)
                    .to_string();
                let out = {
                    let mut m = model_ref.borrow_mut();
                    m.xpath_query = x_entry.text().to_string();
                    m.evaluate_xpath(&text);
                    m.xpath_error
                        .clone()
                        .unwrap_or_else(|| m.xpath_results.join("\n"))
                };
                x_res.set_text(&out);
            });
        }
        {
            let guard_flag = sync_guard.clone();
            let cb = on_content_changed.clone();
            let model_ref = model.clone();
            let tv_ref = tree_view.clone();
            let status_ref = status_label.clone();
            let pic_ref = svg_picture.clone();
            source_buffer.connect_changed(move |buf| {
                if guard_flag.get() {
                    return;
                }
                let text = buf
                    .text(&buf.start_iter(), &buf.end_iter(), false)
                    .to_string();
                {
                    let mut m = model_ref.borrow_mut();
                    m.load(&text, "application/xml");
                    let roots = m
                        .root
                        .as_ref()
                        .map(|r| vec![TreeRowData::from_xml_node(r)])
                        .unwrap_or_default();
                    attach_tree_rows(&tv_ref, &roots, false);
                    if let Some(err) = &m.parse_error {
                        status_ref.set_text(&format!("XML error: {err}"));
                    } else {
                        status_ref.set_text("Valid XML");
                    }
                    if let Some(svg) = &m.sanitized_svg
                        && let Some(tex) = load_texture_from_bytes(svg.as_bytes())
                    {
                        pic_ref.set_paintable(Some(&tex));
                    }
                }
                cb(text);
            });
        }

        let pane = XmlPaneWidgets {
            model,
            tree_view,
            source_view,
            source_buffer,
            xpath_result_label,
            status_label,
            svg_picture,
            mode_stack,
        };
        (root, pane)
    }

    fn build_jsonl_pane(
        sync_guard: &Rc<Cell<bool>>,
        on_content_changed: &Rc<dyn Fn(String)>,
    ) -> (gtk4::Box, JsonlPaneWidgets) {
        let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        let toolbar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let table_btn = gtk4::Button::with_label("Table");
        let source_btn = gtk4::Button::with_label("Source");
        let prev_btn = gtk4::Button::with_label("Prev");
        let next_btn = gtk4::Button::with_label("Next");
        let page_label = gtk4::Label::new(Some("Page 1 / 1"));
        let stats_label = gtk4::Label::new(Some("0 rows"));
        stats_label.set_halign(gtk4::Align::End);
        stats_label.set_hexpand(true);
        toolbar.append(&table_btn);
        toolbar.append(&source_btn);
        toolbar.append(&prev_btn);
        toolbar.append(&next_btn);
        toolbar.append(&page_label);
        toolbar.append(&stats_label);

        let filter_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let filter_field_entry = gtk4::Entry::new();
        filter_field_entry.set_placeholder_text(Some("Field (e.g. kind)"));
        let op_labels: Vec<&str> = JsonlFilterOperator::all()
            .iter()
            .map(|o| o.display_title())
            .collect();
        let filter_op_dropdown = gtk4::DropDown::from_strings(&op_labels);
        let filter_val_entry = gtk4::Entry::new();
        filter_val_entry.set_placeholder_text(Some("Value"));
        filter_val_entry.set_hexpand(true);
        let apply_filter_btn = gtk4::Button::with_label("Filter");
        let clear_filter_btn = gtk4::Button::with_label("Clear");
        filter_bar.append(&filter_field_entry);
        filter_bar.append(&filter_op_dropdown);
        filter_bar.append(&filter_val_entry);
        filter_bar.append(&apply_filter_btn);
        filter_bar.append(&clear_filter_btn);

        let table_view = gtk4::ColumnView::new(None::<gtk4::SingleSelection>);
        table_view.set_show_column_separators(true);
        table_view.set_show_row_separators(true);
        let table_scroller = gtk4::ScrolledWindow::builder()
            .vexpand(true)
            .hexpand(true)
            .child(&table_view)
            .build();

        let source_view = gtk4::TextView::new();
        source_view.add_css_class("typica-mono-editor");
        let source_buffer = source_view.buffer();
        let source_scroller = gtk4::ScrolledWindow::builder()
            .vexpand(true)
            .hexpand(true)
            .child(&source_view)
            .build();

        let mode_stack = gtk4::Stack::new();
        mode_stack.set_vexpand(true);
        mode_stack.add_named(&table_scroller, Some("table"));
        mode_stack.add_named(&source_scroller, Some("source"));
        mode_stack.set_visible_child_name("table");

        root.append(&toolbar);
        root.append(&filter_bar);
        root.append(&mode_stack);

        let model = Rc::new(RefCell::new(JsonlTableModel::new(50)));
        let pane_widgets = JsonlPaneWidgets {
            model: model.clone(),
            table_view: table_view.clone(),
            source_view,
            source_buffer: source_buffer.clone(),
            filter_field_entry: filter_field_entry.clone(),
            filter_val_entry: filter_val_entry.clone(),
            page_label: page_label.clone(),
            stats_label: stats_label.clone(),
            mode_stack: mode_stack.clone(),
        };

        {
            let stack_ref = mode_stack.clone();
            table_btn.connect_clicked(move |_| stack_ref.set_visible_child_name("table"));
        }
        {
            let stack_ref = mode_stack.clone();
            source_btn.connect_clicked(move |_| stack_ref.set_visible_child_name("source"));
        }
        {
            let m_ref = model.clone();
            let tv_ref = table_view.clone();
            let p_lbl = page_label.clone();
            let s_lbl = stats_label.clone();
            prev_btn.connect_clicked(move |_| {
                let mut m = m_ref.borrow_mut();
                m.previous_page();
                populate_table_column_view(&tv_ref, &m.displayed_columns(), &m.rows);
                p_lbl.set_text(&format!("Page {} / {}", m.current_page(), m.total_pages()));
                s_lbl.set_text(&format!(
                    "{} rows ({} matched)",
                    m.total_rows, m.matched_rows
                ));
            });
        }
        {
            let m_ref = model.clone();
            let tv_ref = table_view.clone();
            let p_lbl = page_label.clone();
            let s_lbl = stats_label.clone();
            next_btn.connect_clicked(move |_| {
                let mut m = m_ref.borrow_mut();
                m.next_page();
                populate_table_column_view(&tv_ref, &m.displayed_columns(), &m.rows);
                p_lbl.set_text(&format!("Page {} / {}", m.current_page(), m.total_pages()));
                s_lbl.set_text(&format!(
                    "{} rows ({} matched)",
                    m.total_rows, m.matched_rows
                ));
            });
        }
        {
            let m_ref = model.clone();
            let tv_ref = table_view.clone();
            let f_field = filter_field_entry.clone();
            let f_op = filter_op_dropdown.clone();
            let f_val = filter_val_entry.clone();
            let p_lbl = page_label.clone();
            let s_lbl = stats_label.clone();
            apply_filter_btn.connect_clicked(move |_| {
                let ops = JsonlFilterOperator::all();
                let op = ops
                    .get(f_op.selected() as usize)
                    .copied()
                    .unwrap_or(JsonlFilterOperator::Eq);
                let mut m = m_ref.borrow_mut();
                m.apply_filter(&f_field.text(), op, &f_val.text(), &[]);
                populate_table_column_view(&tv_ref, &m.displayed_columns(), &m.rows);
                p_lbl.set_text(&format!("Page {} / {}", m.current_page(), m.total_pages()));
                s_lbl.set_text(&format!(
                    "{} rows ({} matched)",
                    m.total_rows, m.matched_rows
                ));
            });
        }
        {
            let m_ref = model.clone();
            let tv_ref = table_view.clone();
            let f_field = filter_field_entry;
            let f_val = filter_val_entry;
            let p_lbl = page_label;
            let s_lbl = stats_label;
            clear_filter_btn.connect_clicked(move |_| {
                f_field.set_text("");
                f_val.set_text("");
                let mut m = m_ref.borrow_mut();
                m.clear_filter();
                populate_table_column_view(&tv_ref, &m.displayed_columns(), &m.rows);
                p_lbl.set_text(&format!("Page {} / {}", m.current_page(), m.total_pages()));
                s_lbl.set_text(&format!(
                    "{} rows ({} matched)",
                    m.total_rows, m.matched_rows
                ));
            });
        }
        {
            let guard_flag = sync_guard.clone();
            let cb = on_content_changed.clone();
            let m_ref = model;
            let tv_ref = table_view;
            source_buffer.connect_changed(move |buf| {
                if guard_flag.get() {
                    return;
                }
                let text = buf
                    .text(&buf.start_iter(), &buf.end_iter(), false)
                    .to_string();
                {
                    let mut m = m_ref.borrow_mut();
                    m.load_inline(&text);
                    populate_table_column_view(&tv_ref, &m.displayed_columns(), &m.rows);
                }
                cb(text);
            });
        }

        (root, pane_widgets)
    }

    fn build_html_pane(
        sync_guard: &Rc<Cell<bool>>,
        on_content_changed: &Rc<dyn Fn(String)>,
    ) -> (gtk4::Box, HtmlPaneWidgets) {
        let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        let toolbar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let preview_btn = gtk4::Button::with_label("Safe Preview");
        let source_btn = gtk4::Button::with_label("Source");
        let split_btn = gtk4::Button::with_label("Split");
        let safety_label = gtk4::Label::new(Some("Sandboxed Preview (JS disabled)"));
        safety_label.set_halign(gtk4::Align::End);
        safety_label.set_hexpand(true);
        toolbar.append(&preview_btn);
        toolbar.append(&source_btn);
        toolbar.append(&split_btn);
        toolbar.append(&safety_label);

        let preview_view = gtk4::TextView::new();
        preview_view.set_editable(false);
        preview_view.set_wrap_mode(gtk4::WrapMode::WordChar);
        preview_view.add_css_class("typica-prose-editor");
        let preview_buffer = preview_view.buffer();
        let preview_scroller = gtk4::ScrolledWindow::builder()
            .vexpand(true)
            .hexpand(true)
            .child(&preview_view)
            .build();

        let source_view = gtk4::TextView::new();
        source_view.set_wrap_mode(gtk4::WrapMode::WordChar);
        source_view.add_css_class("typica-mono-editor");
        let source_buffer = source_view.buffer();
        let source_scroller = gtk4::ScrolledWindow::builder()
            .vexpand(true)
            .hexpand(true)
            .child(&source_view)
            .build();

        let split_preview_view = gtk4::TextView::with_buffer(&preview_buffer);
        split_preview_view.set_editable(false);
        split_preview_view.set_wrap_mode(gtk4::WrapMode::WordChar);
        split_preview_view.add_css_class("typica-prose-editor");
        let split_source_view = gtk4::TextView::with_buffer(&source_buffer);
        split_source_view.set_wrap_mode(gtk4::WrapMode::WordChar);
        split_source_view.add_css_class("typica-mono-editor");
        let split_paned = gtk4::Paned::new(gtk4::Orientation::Horizontal);
        split_paned.set_start_child(Some(
            &gtk4::ScrolledWindow::builder()
                .vexpand(true)
                .hexpand(true)
                .child(&split_source_view)
                .build(),
        ));
        split_paned.set_end_child(Some(
            &gtk4::ScrolledWindow::builder()
                .vexpand(true)
                .hexpand(true)
                .child(&split_preview_view)
                .build(),
        ));

        let mode_stack = gtk4::Stack::new();
        mode_stack.set_vexpand(true);
        mode_stack.add_named(&preview_scroller, Some("preview"));
        mode_stack.add_named(&source_scroller, Some("source"));
        mode_stack.add_named(&split_paned, Some("split"));
        mode_stack.set_visible_child_name("preview");

        root.append(&toolbar);
        root.append(&mode_stack);

        let model = Rc::new(RefCell::new(HtmlViewerModel::default()));
        {
            let stack_ref = mode_stack.clone();
            preview_btn.connect_clicked(move |_| stack_ref.set_visible_child_name("preview"));
        }
        {
            let stack_ref = mode_stack.clone();
            source_btn.connect_clicked(move |_| stack_ref.set_visible_child_name("source"));
        }
        {
            let stack_ref = mode_stack.clone();
            split_btn.connect_clicked(move |_| stack_ref.set_visible_child_name("split"));
        }
        {
            let guard_flag = sync_guard.clone();
            let cb = on_content_changed.clone();
            let m_ref = model.clone();
            let p_buf = preview_buffer.clone();
            let s_lbl = safety_label.clone();
            source_buffer.connect_changed(move |buf| {
                if guard_flag.get() {
                    return;
                }
                let text = buf
                    .text(&buf.start_iter(), &buf.end_iter(), false)
                    .to_string();
                {
                    let mut m = m_ref.borrow_mut();
                    m.load(&text);
                    s_lbl.set_text(&format!(
                        "Sandboxed Preview (JS disabled; stripped {} tags, {} attrs)",
                        m.stripped_elements, m.stripped_attributes
                    ));
                    Self::render_html_preview(&p_buf, &m);
                }
                cb(text);
            });
        }

        let pane = HtmlPaneWidgets {
            model,
            preview_buffer,
            source_view,
            split_source_view,
            source_buffer,
            safety_label,
            mode_stack,
        };
        (root, pane)
    }

    fn build_link_pane(
        sync_guard: &Rc<Cell<bool>>,
        on_content_changed: &Rc<dyn Fn(String)>,
    ) -> (gtk4::Box, LinkPaneWidgets) {
        let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        let toolbar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let card_btn = gtk4::Button::with_label("Card");
        let snapshot_btn = gtk4::Button::with_label("Reader Snapshot");
        let raw_btn = gtk4::Button::with_label("Raw JSON");
        let open_btn = gtk4::Button::with_label("Open in Browser");
        toolbar.append(&card_btn);
        toolbar.append(&snapshot_btn);
        toolbar.append(&raw_btn);
        toolbar.append(&open_btn);

        let card_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        card_box.add_css_class("typica-viewer-card");
        let url_entry = gtk4::Entry::new();
        url_entry.set_placeholder_text(Some("https://..."));
        let site_label = gtk4::Label::new(Some("Site: unknown"));
        site_label.set_halign(gtk4::Align::Start);
        let desc_label = gtk4::Label::new(None);
        desc_label.set_halign(gtk4::Align::Start);
        desc_label.set_wrap(true);
        let tags_label = gtk4::Label::new(None);
        tags_label.set_halign(gtk4::Align::Start);
        let links_label = gtk4::Label::new(None);
        links_label.set_halign(gtk4::Align::Start);
        let notes_view = gtk4::TextView::new();
        notes_view.set_wrap_mode(gtk4::WrapMode::WordChar);
        notes_view.add_css_class("typica-prose-editor");
        let notes_buffer = notes_view.buffer();
        let notes_scroller = gtk4::ScrolledWindow::builder()
            .vexpand(true)
            .hexpand(true)
            .child(&notes_view)
            .build();
        card_box.append(&url_entry);
        card_box.append(&site_label);
        card_box.append(&desc_label);
        card_box.append(&tags_label);
        card_box.append(&links_label);
        card_box.append(&notes_scroller);

        let snapshot_view = gtk4::TextView::new();
        snapshot_view.set_editable(false);
        snapshot_view.set_wrap_mode(gtk4::WrapMode::WordChar);
        snapshot_view.add_css_class("typica-prose-editor");
        let snapshot_buffer = snapshot_view.buffer();
        let snapshot_scroller = gtk4::ScrolledWindow::builder()
            .vexpand(true)
            .hexpand(true)
            .child(&snapshot_view)
            .build();

        let raw_view = gtk4::TextView::new();
        raw_view.set_editable(false);
        raw_view.add_css_class("typica-mono-editor");
        let raw_buffer = raw_view.buffer();
        let raw_scroller = gtk4::ScrolledWindow::builder()
            .vexpand(true)
            .hexpand(true)
            .child(&raw_view)
            .build();

        let mode_stack = gtk4::Stack::new();
        mode_stack.set_vexpand(true);
        mode_stack.add_named(&card_box, Some("card"));
        mode_stack.add_named(&snapshot_scroller, Some("snapshot"));
        mode_stack.add_named(&raw_scroller, Some("raw"));
        mode_stack.set_visible_child_name("card");

        root.append(&toolbar);
        root.append(&mode_stack);

        let model = Rc::new(RefCell::new(LinkViewerModel::default()));
        {
            let s = mode_stack.clone();
            card_btn.connect_clicked(move |_| s.set_visible_child_name("card"));
        }
        {
            let s = mode_stack.clone();
            snapshot_btn.connect_clicked(move |_| s.set_visible_child_name("snapshot"));
        }
        {
            let s = mode_stack.clone();
            raw_btn.connect_clicked(move |_| s.set_visible_child_name("raw"));
        }
        {
            let m_ref = model.clone();
            open_btn.connect_clicked(move |btn| {
                if let Some(url) = m_ref.borrow().openable_url() {
                    let launcher = gtk4::UriLauncher::new(&url);
                    let parent = btn.root().and_downcast::<gtk4::Window>();
                    launcher.launch(parent.as_ref(), gtk4::gio::Cancellable::NONE, |_| {});
                }
            });
        }
        {
            let guard_flag = sync_guard.clone();
            let cb = on_content_changed.clone();
            let m_ref = model.clone();
            let raw_buf = raw_buffer.clone();
            url_entry.connect_changed(move |entry| {
                if guard_flag.get() {
                    return;
                }
                let serialized = {
                    let mut m = m_ref.borrow_mut();
                    m.url = entry.text().to_string();
                    m.serialized_content_inline()
                };
                raw_buf.set_text(&serialized);
                cb(serialized);
            });
        }
        {
            let guard_flag = sync_guard.clone();
            let cb = on_content_changed.clone();
            let m_ref = model.clone();
            let raw_buf = raw_buffer.clone();
            let links_lbl = links_label.clone();
            notes_buffer.connect_changed(move |buf| {
                if guard_flag.get() {
                    return;
                }
                let text = buf
                    .text(&buf.start_iter(), &buf.end_iter(), false)
                    .to_string();
                let (serialized, linked_summary) = {
                    let mut m = m_ref.borrow_mut();
                    m.set_notes(text);
                    let ids: Vec<String> = m
                        .extracted_links
                        .iter()
                        .map(|l| l.target_id.clone())
                        .collect();
                    let summary = format!(
                        "Extracted wiki/typica links: {}",
                        if ids.is_empty() {
                            "none".to_string()
                        } else {
                            ids.join(", ")
                        }
                    );
                    (m.serialized_content_inline(), summary)
                };
                links_lbl.set_text(&linked_summary);
                raw_buf.set_text(&serialized);
                cb(serialized);
            });
        }

        let pane = LinkPaneWidgets {
            model,
            url_entry,
            site_label,
            desc_label,
            tags_label,
            links_label,
            notes_buffer,
            snapshot_buffer,
            raw_buffer,
        };
        (root, pane)
    }

    fn build_image_pane(
        sync_guard: &Rc<Cell<bool>>,
        on_content_changed: &Rc<dyn Fn(String)>,
        blob_callbacks: &Rc<RefCell<Option<ViewerBlobCallbacks>>>,
    ) -> (gtk4::Box, ImagePaneWidgets) {
        let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        let toolbar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let zoom_out_btn = gtk4::Button::with_label("-");
        let zoom_reset_btn = gtk4::Button::with_label("100%");
        let zoom_in_btn = gtk4::Button::with_label("+");
        let zoom_label = gtk4::Label::new(Some("100%"));
        let fetch_blob_btn = gtk4::Button::with_label("Fetch Blob");
        let fetch_thumb_btn = gtk4::Button::with_label("Fetch Thumb");
        let upload_thumb_btn = gtk4::Button::with_label("Upload Thumb");
        let thumb_path_entry = gtk4::Entry::new();
        thumb_path_entry.set_placeholder_text(Some("Optional thumbnail file path..."));
        thumb_path_entry.set_hexpand(true);
        toolbar.append(&zoom_out_btn);
        toolbar.append(&zoom_reset_btn);
        toolbar.append(&zoom_in_btn);
        toolbar.append(&zoom_label);
        toolbar.append(&fetch_blob_btn);
        toolbar.append(&fetch_thumb_btn);
        toolbar.append(&upload_thumb_btn);

        let blob_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let blob_status_label = gtk4::Label::new(Some("No binary blob attached"));
        blob_status_label.set_halign(gtk4::Align::Start);
        blob_status_label.add_css_class("dim-label");
        blob_bar.append(&blob_status_label);
        blob_bar.append(&thumb_path_entry);

        let picture = gtk4::Picture::new();
        picture.set_can_shrink(true);
        picture.set_content_fit(gtk4::ContentFit::Contain);
        let pic_scroller = gtk4::ScrolledWindow::builder()
            .vexpand(true)
            .hexpand(true)
            .child(&picture)
            .build();

        let meta_box = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
        let caption_entry = gtk4::Entry::new();
        caption_entry.set_placeholder_text(Some("Caption"));
        let alt_entry = gtk4::Entry::new();
        alt_entry.set_placeholder_text(Some("Alt text"));
        let ocr_view = gtk4::TextView::new();
        ocr_view.set_wrap_mode(gtk4::WrapMode::WordChar);
        ocr_view.set_height_request(90);
        let ocr_buffer = ocr_view.buffer();
        meta_box.append(&caption_entry);
        meta_box.append(&alt_entry);
        meta_box.append(&gtk4::Label::new(Some("OCR / Extracted Text")));
        meta_box.append(&ocr_view);

        root.append(&toolbar);
        root.append(&blob_bar);
        root.append(&pic_scroller);
        root.append(&meta_box);

        let model = Rc::new(RefCell::new(ImageViewerModel::default()));
        let active_sha256: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let active_is_e2ee = Rc::new(Cell::new(false));
        let cached_bytes: Rc<RefCell<Option<Vec<u8>>>> = Rc::new(RefCell::new(None));
        let has_full_blob = Rc::new(Cell::new(false));
        let base_size = Rc::new(Cell::new((0i32, 0i32)));

        {
            let sha_ref = active_sha256.clone();
            let cb_ref = blob_callbacks.clone();
            let status_ref = blob_status_label.clone();
            fetch_blob_btn.connect_clicked(move |_| {
                if let Some(sha) = sha_ref.borrow().clone()
                    && let Some(cbs) = cb_ref.borrow().as_ref()
                {
                    status_ref.set_text("Fetching blob...");
                    (cbs.on_fetch_blob)(sha, true);
                }
            });
        }
        {
            let sha_ref = active_sha256.clone();
            let cb_ref = blob_callbacks.clone();
            let status_ref = blob_status_label.clone();
            fetch_thumb_btn.connect_clicked(move |_| {
                if let Some(sha) = sha_ref.borrow().clone()
                    && let Some(cbs) = cb_ref.borrow().as_ref()
                {
                    status_ref.set_text("Fetching thumbnail...");
                    (cbs.on_fetch_thumbnail)(sha);
                }
            });
        }
        {
            let sha_ref = active_sha256.clone();
            let e2ee_ref = active_is_e2ee.clone();
            let cached_ref = cached_bytes.clone();
            let model_ref = model.clone();
            let path_ref = thumb_path_entry.clone();
            let cb_ref = blob_callbacks.clone();
            let status_ref = blob_status_label.clone();
            upload_thumb_btn.connect_clicked(move |_| {
                if e2ee_ref.get() {
                    status_ref.set_text("Cannot upload unencrypted thumbnail for e2ee_v1 item.");
                    return;
                }
                let Some(sha) = sha_ref.borrow().clone() else {
                    return;
                };
                let path_str = path_ref.text().trim().to_string();
                let payload = if !path_str.is_empty() {
                    match std::fs::read(&path_str) {
                        Ok(bytes) => {
                            Some((bytes, infer_image_mime_from_path(&path_str).to_string()))
                        }
                        Err(err) => {
                            status_ref.set_text(&format!("Failed to read file: {err}"));
                            None
                        }
                    }
                } else if let Some(bytes) = cached_ref.borrow().clone() {
                    Some((bytes, model_ref.borrow().mime_type.clone()))
                } else {
                    status_ref.set_text("Enter a thumbnail file path or fetch the blob first.");
                    None
                };
                if let Some((bytes, mime)) = payload
                    && let Some(cbs) = cb_ref.borrow().as_ref()
                {
                    status_ref.set_text("Uploading thumbnail...");
                    (cbs.on_upload_thumbnail)(sha, bytes, mime);
                }
            });
        }

        let apply_zoom =
            |m: &ImageViewerModel, pic: &gtk4::Picture, lbl: &gtk4::Label, base: (i32, i32)| {
                lbl.set_text(&format!("{:.0}%", m.zoom_scale * 100.0));
                if base.0 > 0 && base.1 > 0 {
                    let w = ((base.0 as f64) * m.zoom_scale).round() as i32;
                    let h = ((base.1 as f64) * m.zoom_scale).round() as i32;
                    pic.set_size_request(w.max(48), h.max(48));
                }
            };

        {
            let m_ref = model.clone();
            let pic_ref = picture.clone();
            let z_lbl = zoom_label.clone();
            let b_ref = base_size.clone();
            zoom_in_btn.connect_clicked(move |_| {
                let mut m = m_ref.borrow_mut();
                m.zoom_in();
                apply_zoom(&m, &pic_ref, &z_lbl, b_ref.get());
            });
        }
        {
            let m_ref = model.clone();
            let pic_ref = picture.clone();
            let z_lbl = zoom_label.clone();
            let b_ref = base_size.clone();
            zoom_out_btn.connect_clicked(move |_| {
                let mut m = m_ref.borrow_mut();
                m.zoom_out();
                apply_zoom(&m, &pic_ref, &z_lbl, b_ref.get());
            });
        }
        {
            let m_ref = model.clone();
            let pic_ref = picture.clone();
            let z_lbl = zoom_label.clone();
            let b_ref = base_size.clone();
            zoom_reset_btn.connect_clicked(move |_| {
                let mut m = m_ref.borrow_mut();
                m.reset_zoom();
                apply_zoom(&m, &pic_ref, &z_lbl, b_ref.get());
            });
        }
        {
            let guard_flag = sync_guard.clone();
            let cb = on_content_changed.clone();
            let m_ref = model.clone();
            caption_entry.connect_changed(move |entry| {
                if guard_flag.get() {
                    return;
                }
                let serialized = {
                    let mut m = m_ref.borrow_mut();
                    m.caption = entry.text().to_string();
                    m.serialized_content_inline()
                };
                cb(serialized);
            });
        }
        {
            let guard_flag = sync_guard.clone();
            let cb = on_content_changed.clone();
            let m_ref = model.clone();
            alt_entry.connect_changed(move |entry| {
                if guard_flag.get() {
                    return;
                }
                let serialized = {
                    let mut m = m_ref.borrow_mut();
                    m.alt_text = entry.text().to_string();
                    m.serialized_content_inline()
                };
                cb(serialized);
            });
        }
        {
            let guard_flag = sync_guard.clone();
            let cb = on_content_changed.clone();
            let m_ref = model.clone();
            ocr_buffer.connect_changed(move |buf| {
                if guard_flag.get() {
                    return;
                }
                let text = buf
                    .text(&buf.start_iter(), &buf.end_iter(), false)
                    .to_string();
                let serialized = {
                    let mut m = m_ref.borrow_mut();
                    m.ocr_text = text;
                    m.serialized_content_inline()
                };
                cb(serialized);
            });
        }

        let pane = ImagePaneWidgets {
            model,
            active_sha256,
            active_is_e2ee,
            cached_bytes,
            has_full_blob,
            picture,
            zoom_label,
            blob_status_label,
            fetch_blob_btn,
            fetch_thumb_btn,
            upload_thumb_btn,
            thumb_path_entry,
            caption_entry,
            alt_entry,
            ocr_buffer,
            base_size,
        };
        (root, pane)
    }

    fn build_media_pane(
        sync_guard: &Rc<Cell<bool>>,
        on_content_changed: &Rc<dyn Fn(String)>,
        blob_callbacks: &Rc<RefCell<Option<ViewerBlobCallbacks>>>,
    ) -> (gtk4::Box, MediaPaneWidgets) {
        let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        let toolbar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let info_label = gtk4::Label::new(Some("Media"));
        info_label.set_halign(gtk4::Align::Start);
        info_label.set_hexpand(true);
        let fetch_blob_btn = gtk4::Button::with_label("Fetch Media");
        let fetch_poster_btn = gtk4::Button::with_label("Fetch Poster");
        let upload_poster_btn = gtk4::Button::with_label("Upload Poster");
        let stamp_btn = gtk4::Button::with_label("Insert Timestamp");
        toolbar.append(&info_label);
        toolbar.append(&fetch_blob_btn);
        toolbar.append(&fetch_poster_btn);
        toolbar.append(&upload_poster_btn);
        toolbar.append(&stamp_btn);

        let blob_bar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let blob_status_label = gtk4::Label::new(Some("No media blob attached"));
        blob_status_label.set_halign(gtk4::Align::Start);
        blob_status_label.add_css_class("dim-label");
        let poster_path_entry = gtk4::Entry::new();
        poster_path_entry.set_placeholder_text(Some("Poster image file path..."));
        poster_path_entry.set_hexpand(true);
        blob_bar.append(&blob_status_label);
        blob_bar.append(&poster_path_entry);

        let poster_picture = gtk4::Picture::new();
        poster_picture.set_can_shrink(true);
        poster_picture.set_content_fit(gtk4::ContentFit::Contain);
        poster_picture.set_size_request(-1, 180);
        poster_picture.set_visible(false);

        let segments_list = gtk4::ListBox::new();
        let seg_scroller = gtk4::ScrolledWindow::builder()
            .height_request(140)
            .child(&segments_list)
            .build();

        let transcript_view = gtk4::TextView::new();
        transcript_view.set_wrap_mode(gtk4::WrapMode::WordChar);
        transcript_view.add_css_class("typica-prose-editor");
        let transcript_buffer = transcript_view.buffer();
        let trans_scroller = gtk4::ScrolledWindow::builder()
            .vexpand(true)
            .hexpand(true)
            .child(&transcript_view)
            .build();

        let notes_view = gtk4::TextView::new();
        notes_view.set_wrap_mode(gtk4::WrapMode::WordChar);
        notes_view.set_height_request(100);
        let notes_buffer = notes_view.buffer();

        root.append(&toolbar);
        root.append(&blob_bar);
        root.append(&poster_picture);
        root.append(&gtk4::Label::new(Some("Timestamped Segments")));
        root.append(&seg_scroller);
        root.append(&gtk4::Label::new(Some("Transcript")));
        root.append(&trans_scroller);
        root.append(&gtk4::Label::new(Some("Notes")));
        root.append(&notes_view);

        let model = Rc::new(RefCell::new(MediaViewerModel::default()));
        let active_sha256: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let active_is_e2ee = Rc::new(Cell::new(false));
        {
            let sha_ref = active_sha256.clone();
            let cb_ref = blob_callbacks.clone();
            let status_ref = blob_status_label.clone();
            fetch_blob_btn.connect_clicked(move |_| {
                if let Some(sha) = sha_ref.borrow().clone()
                    && let Some(cbs) = cb_ref.borrow().as_ref()
                {
                    status_ref.set_text("Fetching media blob...");
                    (cbs.on_fetch_blob)(sha, true);
                }
            });
        }
        {
            let sha_ref = active_sha256.clone();
            let cb_ref = blob_callbacks.clone();
            let status_ref = blob_status_label.clone();
            fetch_poster_btn.connect_clicked(move |_| {
                if let Some(sha) = sha_ref.borrow().clone()
                    && let Some(cbs) = cb_ref.borrow().as_ref()
                {
                    status_ref.set_text("Fetching poster...");
                    (cbs.on_fetch_thumbnail)(sha);
                }
            });
        }
        {
            let sha_ref = active_sha256.clone();
            let e2ee_ref = active_is_e2ee.clone();
            let path_ref = poster_path_entry.clone();
            let cb_ref = blob_callbacks.clone();
            let status_ref = blob_status_label.clone();
            upload_poster_btn.connect_clicked(move |_| {
                if e2ee_ref.get() {
                    status_ref.set_text("Cannot upload unencrypted poster for e2ee_v1 item.");
                    return;
                }
                let Some(sha) = sha_ref.borrow().clone() else {
                    return;
                };
                let path_str = path_ref.text().trim().to_string();
                if path_str.is_empty() {
                    status_ref.set_text("Enter a poster image file path to upload.");
                    return;
                }
                match std::fs::read(&path_str) {
                    Ok(bytes) => {
                        if let Some(cbs) = cb_ref.borrow().as_ref() {
                            status_ref.set_text("Uploading poster...");
                            (cbs.on_upload_thumbnail)(
                                sha,
                                bytes,
                                infer_image_mime_from_path(&path_str).to_string(),
                            );
                        }
                    }
                    Err(err) => status_ref.set_text(&format!("Failed to read poster: {err}")),
                }
            });
        }
        {
            let m_ref = model.clone();
            let t_buf = transcript_buffer.clone();
            let s_list = segments_list.clone();
            let cb = on_content_changed.clone();
            stamp_btn.connect_clicked(move |_| {
                let (text, serialized) = {
                    let mut m = m_ref.borrow_mut();
                    m.insert_timestamp_at_current_time();
                    Self::refresh_media_segments(&s_list, &m);
                    (m.transcript_text.clone(), m.serialized_content_inline())
                };
                t_buf.set_text(&text);
                cb(serialized);
            });
        }
        {
            let guard_flag = sync_guard.clone();
            let cb = on_content_changed.clone();
            let m_ref = model.clone();
            let s_list = segments_list.clone();
            transcript_buffer.connect_changed(move |buf| {
                if guard_flag.get() {
                    return;
                }
                let text = buf
                    .text(&buf.start_iter(), &buf.end_iter(), false)
                    .to_string();
                let serialized = {
                    let mut m = m_ref.borrow_mut();
                    m.set_transcript(text);
                    Self::refresh_media_segments(&s_list, &m);
                    m.serialized_content_inline()
                };
                cb(serialized);
            });
        }
        {
            let guard_flag = sync_guard.clone();
            let cb = on_content_changed.clone();
            let m_ref = model.clone();
            notes_buffer.connect_changed(move |buf| {
                if guard_flag.get() {
                    return;
                }
                let text = buf
                    .text(&buf.start_iter(), &buf.end_iter(), false)
                    .to_string();
                let serialized = {
                    let mut m = m_ref.borrow_mut();
                    m.notes_text = text;
                    m.serialized_content_inline()
                };
                cb(serialized);
            });
        }

        let pane = MediaPaneWidgets {
            model,
            active_sha256,
            active_is_e2ee,
            info_label,
            blob_status_label,
            poster_picture,
            fetch_blob_btn,
            fetch_poster_btn,
            upload_poster_btn,
            poster_path_entry,
            segments_list,
            transcript_buffer,
            notes_buffer,
        };
        (root, pane)
    }

    fn build_file_pane(
        sync_guard: &Rc<Cell<bool>>,
        on_content_changed: &Rc<dyn Fn(String)>,
        blob_callbacks: &Rc<RefCell<Option<ViewerBlobCallbacks>>>,
    ) -> (gtk4::Box, FilePaneWidgets) {
        let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
        let header_label = gtk4::Label::new(Some("File"));
        header_label.set_halign(gtk4::Align::Start);
        header_label.add_css_class("typica-viewer-card");

        let toolbar = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
        let fetch_blob_btn = gtk4::Button::with_label("Fetch File Blob");
        let fetch_thumb_btn = gtk4::Button::with_label("Fetch Thumb");
        let upload_thumb_btn = gtk4::Button::with_label("Upload Thumb");
        let blob_status_label = gtk4::Label::new(Some("No file blob attached"));
        blob_status_label.set_halign(gtk4::Align::Start);
        blob_status_label.set_hexpand(true);
        blob_status_label.add_css_class("dim-label");
        let thumb_path_entry = gtk4::Entry::new();
        thumb_path_entry.set_placeholder_text(Some("Thumbnail image file path..."));
        toolbar.append(&fetch_blob_btn);
        toolbar.append(&fetch_thumb_btn);
        toolbar.append(&upload_thumb_btn);
        toolbar.append(&thumb_path_entry);
        toolbar.append(&blob_status_label);

        let thumb_picture = gtk4::Picture::new();
        thumb_picture.set_can_shrink(true);
        thumb_picture.set_content_fit(gtk4::ContentFit::Contain);
        thumb_picture.set_size_request(-1, 140);
        thumb_picture.set_visible(false);

        let csv_view = gtk4::ColumnView::new(None::<gtk4::SingleSelection>);
        csv_view.set_show_column_separators(true);
        let csv_scroller = gtk4::ScrolledWindow::builder()
            .vexpand(true)
            .hexpand(true)
            .child(&csv_view)
            .build();

        let text_view = gtk4::TextView::new();
        text_view.set_editable(false);
        text_view.add_css_class("typica-mono-editor");
        let text_buffer = text_view.buffer();
        let text_scroller = gtk4::ScrolledWindow::builder()
            .vexpand(true)
            .hexpand(true)
            .child(&text_view)
            .build();

        let preview_stack = gtk4::Stack::new();
        preview_stack.set_vexpand(true);
        preview_stack.add_named(&csv_scroller, Some("csv"));
        preview_stack.add_named(&text_scroller, Some("text"));

        let notes_view = gtk4::TextView::new();
        notes_view.set_wrap_mode(gtk4::WrapMode::WordChar);
        notes_view.set_height_request(110);
        let notes_buffer = notes_view.buffer();

        root.append(&header_label);
        root.append(&toolbar);
        root.append(&thumb_picture);
        root.append(&preview_stack);
        root.append(&gtk4::Label::new(Some("Notes")));
        root.append(&notes_view);

        let model = Rc::new(RefCell::new(FileViewerModel::default()));
        let active_sha256: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
        let active_is_e2ee = Rc::new(Cell::new(false));
        {
            let sha_ref = active_sha256.clone();
            let cb_ref = blob_callbacks.clone();
            let status_ref = blob_status_label.clone();
            fetch_blob_btn.connect_clicked(move |_| {
                if let Some(sha) = sha_ref.borrow().clone()
                    && let Some(cbs) = cb_ref.borrow().as_ref()
                {
                    status_ref.set_text("Fetching file blob...");
                    (cbs.on_fetch_blob)(sha, true);
                }
            });
        }
        {
            let sha_ref = active_sha256.clone();
            let cb_ref = blob_callbacks.clone();
            let status_ref = blob_status_label.clone();
            fetch_thumb_btn.connect_clicked(move |_| {
                if let Some(sha) = sha_ref.borrow().clone()
                    && let Some(cbs) = cb_ref.borrow().as_ref()
                {
                    status_ref.set_text("Fetching thumbnail...");
                    (cbs.on_fetch_thumbnail)(sha);
                }
            });
        }
        {
            let sha_ref = active_sha256.clone();
            let e2ee_ref = active_is_e2ee.clone();
            let path_ref = thumb_path_entry.clone();
            let cb_ref = blob_callbacks.clone();
            let status_ref = blob_status_label.clone();
            upload_thumb_btn.connect_clicked(move |_| {
                if e2ee_ref.get() {
                    status_ref.set_text("Cannot upload unencrypted thumbnail for e2ee_v1 item.");
                    return;
                }
                let Some(sha) = sha_ref.borrow().clone() else {
                    return;
                };
                let path_str = path_ref.text().trim().to_string();
                if path_str.is_empty() {
                    status_ref.set_text("Enter a thumbnail image file path to upload.");
                    return;
                }
                match std::fs::read(&path_str) {
                    Ok(bytes) => {
                        if let Some(cbs) = cb_ref.borrow().as_ref() {
                            status_ref.set_text("Uploading thumbnail...");
                            (cbs.on_upload_thumbnail)(
                                sha,
                                bytes,
                                infer_image_mime_from_path(&path_str).to_string(),
                            );
                        }
                    }
                    Err(err) => status_ref.set_text(&format!("Failed to read file: {err}")),
                }
            });
        }
        {
            let guard_flag = sync_guard.clone();
            let cb = on_content_changed.clone();
            let m_ref = model.clone();
            notes_buffer.connect_changed(move |buf| {
                if guard_flag.get() {
                    return;
                }
                let text = buf
                    .text(&buf.start_iter(), &buf.end_iter(), false)
                    .to_string();
                let serialized = {
                    let mut m = m_ref.borrow_mut();
                    m.notes_text = text;
                    m.serialized_content_inline()
                };
                cb(serialized);
            });
        }

        let pane = FilePaneWidgets {
            model,
            active_sha256,
            active_is_e2ee,
            header_label,
            blob_status_label,
            thumb_picture,
            fetch_blob_btn,
            fetch_thumb_btn,
            upload_thumb_btn,
            thumb_path_entry,
            csv_view,
            text_buffer,
            notes_buffer,
            preview_stack,
        };
        (root, pane)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tree_list_store_and_jsonl_row_store_work_headless() {
        let mut json_model = JsonTreeModel::default();
        json_model.load(r#"{"a":{"b":1},"c":[true,false]}"#);
        let tree_rows: Vec<TreeRowData> = json_model
            .roots
            .iter()
            .map(TreeRowData::from_json_node)
            .collect();
        let store = build_tree_list_store(&tree_rows);
        assert_eq!(store.n_items(), 1);
        let first = store
            .item(0)
            .and_downcast::<glib::BoxedAnyObject>()
            .expect("boxed");
        let borrowed = first.try_borrow::<TreeRowData>().expect("borrow");
        assert_eq!(borrowed.id, "$");
        assert_eq!(borrowed.label, "$");
        assert_eq!(borrowed.children.len(), 2);

        let mut jsonl = JsonlTableModel::new(10);
        jsonl.load_inline("{\"id\":1,\"name\":\"alpha\"}\n{\"id\":2,\"name\":\"beta\"}\n");
        let row_store = build_jsonl_row_store(&jsonl.rows);
        assert_eq!(row_store.n_items(), 2);

        let csv_store = build_csv_row_store(
            &["col1".to_string(), "col2".to_string()],
            &[vec!["x".to_string(), "y".to_string()]],
        );
        assert_eq!(csv_store.n_items(), 1);
    }
}
