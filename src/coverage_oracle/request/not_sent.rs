//! The request fields the crate never sends, each with its reason.

use super::super::Allowed;

/// Fields the 3.9.0 baseline bump added and the crate does not send yet,
/// grouped by the absorption phase that models them. Enumerated debt: each
/// entry goes when its field is modeled.
const AGENT_FIELD: &str = "New in the 3.9.0 baseline, with agent templates: \
     not sent until that resource is modeled.";
const ENV_FIELD: &str = "New in the 3.9.0 baseline (environment mode and \
     config): not sent until it is modeled.";
const MEDIA_PROCESSING: &str = "New in the 3.9.0 baseline (media processing \
     options): not sent until it is modeled.";
const CACHE_CONTROL: &str = "New in the 3.9.0 baseline (cache control): \
     not sent until it is modeled.";
const TOOL_SEARCH: &str = "New in the 3.9.0 baseline (tool search and \
     defer_loading): not sent until it is modeled.";
const SYSTEM_INPUT: &str = "New in the 3.9.0 baseline (system-input step): \
     not sent until it is modeled.";
const IMAGE_ANNOTATION: &str = "New in the 3.9.0 baseline (image \
     annotations): not sent until it is modeled.";
const FIELD_BATCH: &str = "New in the 3.9.0 baseline: not sent until it is \
     modeled in the field batch.";

/// Request fields the crate never sends.
pub(in crate::coverage_oracle) const NOT_SENT: &[Allowed] = &[
    // Deprecated in the bindings, and either superseded or rejected live.
    (
        "interactions.CreateModelInteraction.response_mime_type",
        "Deprecated; superseded by response_format, and removed from the crate.",
    ),
    (
        "interactions.CreateAgentInteraction.response_mime_type",
        "Deprecated; superseded by response_format, and removed from the crate.",
    ),
    (
        "interactions.CreateModelInteraction.cached_content",
        "Deprecated; rejected live with 400 Unknown parameter (2026-09-24, \
         the 2.25.0 sweep in docs/INTERACTIONS_API_GAP.md; D-005).",
    ),
    (
        "interactions.TranscriptionConfig.language_hints",
        "Deprecated; rejected live with 400 Unknown parameter (2026-09-24, \
         the 2.25.0 sweep in docs/INTERACTIONS_API_GAP.md; D-005).",
    ),
    (
        "interactions.SpeakerConfig.speakers",
        "The crate sends speech_config as the list arm, accepted on every TTS model \
         (live 2026-09-24); the {speakers} object arm is read, never sent.",
    ),
    (
        "legacy.UploadFileConfig.mimeType",
        "Sent as the upload session's X-Goog-Upload-Header-Content-Type header, \
         which the API stores as the file's mimeType, rather than in the start \
         request's `file` object beside the name and display name.",
    ),
    (
        "voices.VoiceInput.sample_audio",
        "Output only: a sample sent on create is ignored, and the response carries \
         one the API generated (live 2026-11-05). Read on `Voice::sample_audio`.",
    ),
    ("agents.Agent.environment", AGENT_FIELD),
    ("agents.Agent.environment_id", AGENT_FIELD),
    ("agents.Agent.template", AGENT_FIELD),
    (
        "environments.CreateEnvironmentRequest.custom_config",
        ENV_FIELD,
    ),
    ("environments.CreateEnvironmentRequest.env", ENV_FIELD),
    ("environments.CreateEnvironmentRequest.mode", ENV_FIELD),
    (
        "environments.CreateEnvironmentRequest.system_instruction",
        ENV_FIELD,
    ),
    ("interactions.AudioContent.processing", MEDIA_PROCESSING),
    (
        "interactions.AudioStaticMediaProcessing.end_offset",
        MEDIA_PROCESSING,
    ),
    (
        "interactions.AudioStaticMediaProcessing.start_offset",
        MEDIA_PROCESSING,
    ),
    (
        "interactions.AudioStaticMediaProcessing.type",
        MEDIA_PROCESSING,
    ),
    (
        "interactions.CreateModelInteraction.cache_control",
        CACHE_CONTROL,
    ),
    ("interactions.DocumentContent.processing", MEDIA_PROCESSING),
    ("interactions.DocumentContent.resolution", MEDIA_PROCESSING),
    (
        "interactions.DocumentStaticMediaProcessing.page_options",
        MEDIA_PROCESSING,
    ),
    (
        "interactions.DocumentStaticMediaProcessing.spreadsheet_options",
        MEDIA_PROCESSING,
    ),
    (
        "interactions.DocumentStaticMediaProcessing.type",
        MEDIA_PROCESSING,
    ),
    ("interactions.Environment.custom_config", ENV_FIELD),
    ("interactions.Environment.mode", ENV_FIELD),
    ("interactions.Function.defer_loading", TOOL_SEARCH),
    ("interactions.Function.short_description", TOOL_SEARCH),
    (
        "interactions.GenerationConfig.stream_function_call_arguments",
        FIELD_BATCH,
    ),
    ("interactions.ImageConfig.person_generation", FIELD_BATCH),
    ("interactions.ImageConfig.prominent_people", FIELD_BATCH),
    ("interactions.ImageConfig.task", FIELD_BATCH),
    ("interactions.ImageContent.annotations", IMAGE_ANNOTATION),
    (
        "interactions.ImageMetadata.reference_type",
        IMAGE_ANNOTATION,
    ),
    ("interactions.ImageMetadata.type", IMAGE_ANNOTATION),
    ("interactions.ImageResponseFormat.background", FIELD_BATCH),
    ("interactions.ImageResponseFormat.gcs_uri", FIELD_BATCH),
    ("interactions.ImageURLCitation.image_url", IMAGE_ANNOTATION),
    ("interactions.ImageURLCitation.title", IMAGE_ANNOTATION),
    ("interactions.ImageURLCitation.type", IMAGE_ANNOTATION),
    ("interactions.ImageURLCitation.url", IMAGE_ANNOTATION),
    ("interactions.MCPServer.defer_loading", TOOL_SEARCH),
    (
        "interactions.PageProcessingOptions.content_layers",
        MEDIA_PROCESSING,
    ),
    (
        "interactions.PageProcessingOptions.end_page",
        MEDIA_PROCESSING,
    ),
    (
        "interactions.PageProcessingOptions.start_page",
        MEDIA_PROCESSING,
    ),
    ("interactions.RequestCacheControl.mode", CACHE_CONTROL),
    ("interactions.SpeakerConfig.text_normalization", FIELD_BATCH),
    (
        "interactions.SpreadsheetProcessingOptions.content_layers",
        MEDIA_PROCESSING,
    ),
    (
        "interactions.SpreadsheetProcessingOptions.sheet_index",
        MEDIA_PROCESSING,
    ),
    (
        "interactions.SpreadsheetProcessingOptions.visible_cells",
        MEDIA_PROCESSING,
    ),
    (
        "interactions.StaticMediaProcessing.content_layers",
        MEDIA_PROCESSING,
    ),
    ("interactions.SystemInputStep.added_tools", SYSTEM_INPUT),
    ("interactions.SystemInputStep.content", SYSTEM_INPUT),
    ("interactions.SystemInputStep.removed_tools", SYSTEM_INPUT),
    ("interactions.SystemInputStep.type", SYSTEM_INPUT),
    ("interactions.ToolSearch.description", TOOL_SEARCH),
    ("interactions.ToolSearch.execution", TOOL_SEARCH),
    ("interactions.ToolSearch.name", TOOL_SEARCH),
    ("interactions.ToolSearch.parameters", TOOL_SEARCH),
    ("interactions.ToolSearch.type", TOOL_SEARCH),
    ("interactions.ToolSearchCallStep.arguments", TOOL_SEARCH),
    ("interactions.ToolSearchCallStep.id", TOOL_SEARCH),
    ("interactions.ToolSearchCallStep.signature", TOOL_SEARCH),
    ("interactions.ToolSearchCallStep.type", TOOL_SEARCH),
    (
        "interactions.ToolSearchCallStepArguments.function_names",
        TOOL_SEARCH,
    ),
    ("interactions.ToolSearchResultStep.call_id", TOOL_SEARCH),
    ("interactions.ToolSearchResultStep.result", TOOL_SEARCH),
    ("interactions.ToolSearchResultStep.signature", TOOL_SEARCH),
    ("interactions.ToolSearchResultStep.type", TOOL_SEARCH),
    ("interactions.URLCitation.image_url", FIELD_BATCH),
    ("interactions.WordInfo.language_code", FIELD_BATCH),
];
