//! The response fields and values the crate does not model yet, each with
//! its reason.

use super::Allowed;

const GAP_FIELD: &str = "New in the 3.9.0 baseline: not modeled yet; \
     enumerated debt until modeled. It lands in `extra` if it comes.";
const GAP_VALUE: &str = "New in the 3.9.0 baseline: not modeled yet; \
     enumerated debt until modeled. It reads as `Unknown` if it comes.";
const LIVE_FIELD: &str = "New in the 3.12.0 baseline, for live sessions, \
     which the crate does not open: on no response checked live 2026-12-24. \
     It lands in `extra` if it comes.";
/// Fields and values the crate does not model yet: the next modeling
/// pass's work list, empty when the crate has caught up with the snapshot.
pub(super) const GAPS: &[Allowed] = &[
    ("agents.Agent.environment", GAP_FIELD),
    ("Agent.environment", GAP_FIELD),
    ("agents.Agent.environment_id", GAP_FIELD),
    ("Agent.environment_id", GAP_FIELD),
    ("agents.Agent.template", GAP_FIELD),
    ("Agent.template", GAP_FIELD),
    ("environments.Environment.custom_config", GAP_FIELD),
    ("Environment.custom_config", GAP_FIELD),
    ("environments.Environment.environment_key", GAP_FIELD),
    ("Environment.environment_key", GAP_FIELD),
    ("environments.Environment.mode", GAP_FIELD),
    ("Environment.mode", GAP_FIELD),
    ("interactions.AudioContent.processing", GAP_FIELD),
    ("AudioContent.processing", GAP_FIELD),
    ("interactions.DocumentContent.processing", GAP_FIELD),
    ("DocumentContent.processing", GAP_FIELD),
    ("interactions.DocumentContent.resolution", GAP_FIELD),
    ("DocumentContent.resolution", GAP_FIELD),
    ("interactions.Environment.custom_config", GAP_FIELD),
    ("interactions.Environment.mode", GAP_FIELD),
    ("interactions.Function.defer_loading", GAP_FIELD),
    ("Function.defer_loading", GAP_FIELD),
    ("interactions.Function.short_description", GAP_FIELD),
    ("Function.short_description", GAP_FIELD),
    (
        "interactions.GenerationConfig.stream_function_call_arguments",
        GAP_FIELD,
    ),
    ("interactions.ImageConfig.person_generation", GAP_FIELD),
    ("interactions.ImageConfig.prominent_people", GAP_FIELD),
    ("interactions.ImageConfig.task", GAP_FIELD),
    ("interactions.ImageContent.annotations", GAP_FIELD),
    ("ImageContent.annotations", GAP_FIELD),
    ("interactions.ImageResponseFormat.background", GAP_FIELD),
    ("ImageResponseFormat.background", GAP_FIELD),
    ("interactions.ImageResponseFormat.gcs_uri", GAP_FIELD),
    ("interactions.MCPServer.defer_loading", GAP_FIELD),
    ("interactions.SpeakerConfig.text_normalization", GAP_FIELD),
    (
        "interactions.StaticMediaProcessing.content_layers",
        GAP_FIELD,
    ),
    ("StaticMediaProcessing.content_layers", GAP_FIELD),
    ("interactions.URLCitation.image_url", GAP_FIELD),
    ("interactions.WordInfo.language_code", GAP_FIELD),
    ("WordInfo.language_code", GAP_FIELD),
    ("interactions.Interaction.status=idle", GAP_VALUE),
    (
        "interactions.InteractionStatusUpdate.status=idle",
        GAP_VALUE,
    ),
    ("interactions.ImageResponseFormat.image_size=8K", GAP_VALUE),
    ("ImageResponseFormat.image_size=8K", GAP_VALUE),
    ("interactions.SystemInputStep.type=system_input", GAP_VALUE),
    ("SystemInputStep.type=system_input", GAP_VALUE),
    (
        "interactions.ToolSearchCallStep.type=tool_search_call",
        GAP_VALUE,
    ),
    ("ToolSearchCallStep.type=tool_search_call", GAP_VALUE),
    (
        "interactions.ToolSearchResultStep.type=tool_search_result",
        GAP_VALUE,
    ),
    ("ToolSearchResultStep.type=tool_search_result", GAP_VALUE),
    ("interactions.ToolSearch.type=tool_search", GAP_VALUE),
    ("ToolSearch.type=tool_search", GAP_VALUE),
    ("interactions.Function.type=function", GAP_VALUE),
    (
        "interactions.ImageAnnotationDelta.type=image_annotation_delta",
        GAP_VALUE,
    ),
    (
        "ImageAnnotationDelta.type=image_annotation_delta",
        GAP_VALUE,
    ),
    (
        "interactions.InteractionSseEventInteraction.status=idle",
        GAP_VALUE,
    ),
    (
        "interactions.ToolSearchCallDelta.type=tool_search_call",
        GAP_VALUE,
    ),
    ("ToolSearchCallDelta.type=tool_search_call", GAP_VALUE),
    (
        "interactions.ToolSearchResultDelta.type=tool_search_result",
        GAP_VALUE,
    ),
    ("ToolSearchResultDelta.type=tool_search_result", GAP_VALUE),
    ("CreateAgentInteractionParams.response_format", GAP_FIELD),
    ("CreateAgentInteractionParams.response_format=8K", GAP_VALUE),
    ("EnvironmentConfig.custom_config", GAP_FIELD),
    ("EnvironmentConfig.mode", GAP_FIELD),
    ("Function.type=function", GAP_VALUE),
    ("Interaction.response_format", GAP_FIELD),
    ("Interaction.response_format=8K", GAP_VALUE),
    ("McpServer.credential", GAP_FIELD),
    ("McpServer.defer_loading", GAP_FIELD),
    ("UrlCitation.image_url", GAP_FIELD),
    ("interactions.GenerationConfig.audio_config", LIVE_FIELD),
    (
        "interactions.GenerationConfig.proactivity_config",
        LIVE_FIELD,
    ),
    ("interactions.Usage.total_audio_seconds", LIVE_FIELD),
    ("interactions.Usage.total_audio_video_seconds", LIVE_FIELD),
    ("interactions.Usage.total_standby_seconds", LIVE_FIELD),
    (
        "interactions.AudioTiming.type=audio_timing",
        "New in the 3.12.0 baseline: no live response had carried it on \
         2026-12-24. It reads as `Annotation::Unknown` if it comes.",
    ),
];
