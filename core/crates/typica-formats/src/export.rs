use serde_json::{Value, json};
use typica_model::{Item, ItemKind};

pub fn is_text_item_kind(kind: ItemKind) -> bool {
    matches!(
        kind,
        ItemKind::Markdown
            | ItemKind::Plaintext
            | ItemKind::Link
            | ItemKind::Html
            | ItemKind::Json
            | ItemKind::Jsonl
            | ItemKind::Xml
    )
}

pub fn is_text_preview_eligible(kind: ItemKind, mime_type: &str) -> bool {
    let normalized = mime_type.trim().to_ascii_lowercase();
    is_text_item_kind(kind)
        || normalized.starts_with("text/")
        || normalized == "application/json"
        || normalized.ends_with("+json")
        || normalized == "application/xml"
        || normalized.ends_with("+xml")
}

pub fn extension_for_item(kind: ItemKind, mime_type: &str) -> &'static str {
    let normalized = mime_type.trim().to_ascii_lowercase();
    match kind {
        ItemKind::Markdown => "md",
        ItemKind::Plaintext => "txt",
        ItemKind::Link => "url.txt",
        ItemKind::Html => "html",
        ItemKind::Json => "json",
        ItemKind::Jsonl => "jsonl",
        ItemKind::Xml => match normalized.as_str() {
            "image/svg+xml" => "svg",
            _ => "xml",
        },
        ItemKind::Image => match normalized.as_str() {
            "image/jpeg" | "image/jpg" => "jpg",
            "image/webp" => "webp",
            "image/gif" => "gif",
            "image/heic" => "heic",
            "image/svg+xml" => "svg",
            _ => "png",
        },
        ItemKind::Audio => match normalized.as_str() {
            "audio/wav" | "audio/x-wav" => "wav",
            "audio/mp4" | "audio/x-m4a" | "audio/m4a" => "m4a",
            "audio/ogg" => "ogg",
            _ => "mp3",
        },
        ItemKind::Video => match normalized.as_str() {
            "video/quicktime" => "mov",
            "video/webm" => "webm",
            _ => "mp4",
        },
        ItemKind::File => match normalized.as_str() {
            "application/pdf" => "pdf",
            "text/csv" => "csv",
            "text/plain" => "txt",
            _ => "bin",
        },
    }
}

pub fn sanitize_filename_stem(raw: &str, fallback: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_dot = false;
    let mut prev_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
            prev_dot = false;
            prev_dash = false;
        } else if ch == '-' || ch.is_whitespace() || ch == '/' || ch == '\\' {
            if !prev_dash && !out.is_empty() {
                out.push('-');
                prev_dot = false;
                prev_dash = true;
            }
        } else if ch == '.' && !prev_dot && !out.is_empty() {
            out.push('.');
            prev_dot = true;
            prev_dash = false;
        }
    }
    let trimmed = out.trim_matches(|c| c == '.' || c == '-');
    if trimmed.is_empty() {
        return fallback.to_string();
    }
    let truncated: String = trimmed.chars().take(120).collect();
    let final_stem = truncated.trim_matches(|c| c == '.' || c == '-');
    if final_stem.is_empty() {
        fallback.to_string()
    } else {
        final_stem.to_string()
    }
}

pub fn sanitize_export_filename(title: &str, item_id: &str, ext: &str) -> String {
    let short_id_raw: String = item_id.chars().take(8).collect();
    let short_id = sanitize_filename_stem(&short_id_raw, "unknown");
    let fallback = format!("item-{short_id}");
    let stem = sanitize_filename_stem(title, &fallback);
    format!("{stem}.{ext}")
}

pub fn build_export_json_value(
    item: &Item,
    title: &str,
    content_inline: Option<&str>,
    tags: &[String],
) -> Value {
    json!({
        "id": item.id,
        "kind": item.kind,
        "mime_type": item.mime_type,
        "title": title,
        "content_inline": content_inline,
        "blob_sha256": item.blob_sha256,
        "folder_id": item.folder_id,
        "tags": tags,
        "revision": item.revision,
        "created_at": item.created_at,
        "updated_at": item.updated_at
    })
}

pub fn render_markdown_export(
    item: &Item,
    title: &str,
    body: Option<&str>,
    tags: &[String],
) -> String {
    let id_yaml = serde_json::to_string(&item.id).unwrap_or_else(|_| "\"\"".to_string());
    let title_yaml = serde_json::to_string(title).unwrap_or_else(|_| "\"\"".to_string());
    let kind_yaml =
        serde_json::to_string(item.kind.as_str()).unwrap_or_else(|_| "\"\"".to_string());
    let tags_yaml = serde_json::to_string(tags).unwrap_or_else(|_| "[]".to_string());

    let mut out = format!(
        "---\nid: {id_yaml}\ntitle: {title_yaml}\nkind: {kind_yaml}\ntags: {tags_yaml}\ncreated_at: {}\nupdated_at: {}\n---\n",
        item.created_at, item.updated_at
    );

    if let Some(text) = body {
        if !text.is_empty() {
            out.push('\n');
            out.push_str(text);
            if !text.ends_with('\n') {
                out.push('\n');
            }
        }
    } else if let Some(sha) = item.blob_sha256.as_deref() {
        out.push('\n');
        if item.kind == ItemKind::Image {
            let alt = title.replace(['[', ']', '\n', '\r'], " ");
            out.push_str(&format!("![{alt}](blob://{sha})\n"));
        } else {
            out.push_str(&format!("[blob:{sha}](blob://{sha})\n"));
        }
    }

    out
}
