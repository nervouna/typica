uniffi::setup_scaffolding!();

pub mod error;
pub mod formats;
pub mod keymap;
pub mod theme;
pub mod types;
pub mod workspace;

pub use error::FfiError;
pub use formats::{
    FfiExtractedLink, FfiJsonlSchemaField, FfiJsonlViewport, FfiMarkdownBlock,
    FfiMarkdownBlockKind, FfiMarkdownDocument, FfiMarkdownSpan, FfiMarkdownUpdate, FfiXmlNode,
    apply_json_patch_json, evaluate_jsonpath_json, extract_links, format_json, query_jsonl_text,
    query_jsonl_viewport_from_file, query_xml_nodes, sniff_jsonl_schema_from_file, validate_json,
};
pub use keymap::{
    FfiCommandDescriptor, FfiCommandInvocation, FfiCommandTarget, FfiImeSignal, FfiKeyModifiers,
    FfiKeymapEngine, FfiKeymapMode, FfiKeymapOutput, FfiTextObjectKind, FfiTextObjectScope,
    FfiVimMode, FfiVimMotion, FfiVimOperator, FfiVimTextObject, list_keymap_commands,
    list_sensitive_remote_keymap_commands, validate_keymap_overrides_json,
    validate_remote_keymap_overrides_json,
};
pub use theme::{
    FfiResolvedTheme, FfiSemanticColors, FfiSyntaxColors, FfiThemeAppearance, FfiThemeTypography,
    builtin_theme_presets, resolve_custom_theme_json, resolve_theme,
};
pub use types::{
    FfiAiGlobalPolicy, FfiAiIndexStatus, FfiAiIndexStatusResult, FfiAiReindexResult,
    FfiColdStartSnapshot, FfiConfigEntry, FfiEncryptionMode, FfiExportFormat, FfiExportedItem,
    FfiFolder, FfiFolderAiPolicy, FfiFolderPatch, FfiGraphEdge, FfiGraphNode, FfiGraphSnapshot,
    FfiItem, FfiItemCreate, FfiItemDetail, FfiItemFilter, FfiItemKind, FfiItemLinkNeighbor,
    FfiItemPatch, FfiItemRevision, FfiLinkType, FfiLinkedItemSummary, FfiRemoteSearchHit,
    FfiRemoteSearchMode, FfiRemoteSearchResult, FfiSearchHit, FfiSyncConfig, FfiSyncReport, FfiTag,
    FfiTagSummary, FfiVaultRotationResult, FfiVaultSetupResult, FfiWatchReport,
};
pub use workspace::TypicaWorkspace;
