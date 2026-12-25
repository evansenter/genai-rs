use serde::{Deserialize, Serialize};

use super::VideoLayer;
use crate::wire_fields::{ModeledMap, WireFields};
use std::fmt;

/// How the model processes a video for understanding
/// (wire: `processing` on `video` content).
///
/// This is a union of a bare mode string and an object carrying segment and
/// frame-rate options.
///
/// # What actually reduces token cost
///
/// **The segment window is the cost lever among the `static` forms.** A
/// window cuts the video input tokens; `fps` on its own, the bare
/// `"static"` and an empty `{"type": "static"}` leave them where omitting
/// `processing` does. Reach for [`VideoProcessing::segment()`] with an
/// explicit window when cost matters. [`Agentic`](Self::Agentic) reports no
/// video tokens at all: it bills a varying number of `image` tokens, which
/// has measured cheaper than even a clipped window.
///
/// The magnitudes have changed between measurements, so treat them as
/// observations, not a contract: the measured token counts and their dates
/// are under VideoProcessing in `docs/ENUM_WIRE_FORMATS.md`.
///
/// # Wire forms
///
/// | Variant | JSON |
/// |---------|------|
/// | [`Static`](Self::Static) | `"static"` |
/// | [`Agentic`](Self::Agentic) | `"agentic"` |
/// | [`Auto`](Self::Auto) | `"auto"` |
/// | [`StaticSegment`](Self::StaticSegment) | `{"type": "static", "start_offset": "10.5s", "end_offset": "30s", "fps": 1.0}` |
///
/// [`Static`](Self::Static) and [`StaticSegment`](Self::StaticSegment) are kept
/// distinct so each wire form round-trips to the form it arrived in, rather
/// than normalizing a bare `"static"` into an empty object or vice versa.
///
/// # The video must be inside a `user_input` step
///
/// The API accepts `processing` only when the video content sits inside a
/// [`Step::UserInput`](crate::Step::UserInput). Sending the same content
/// through the bare-content-array input form is rejected:
///
/// ```text
/// 400 Unknown parameter 'processing' at 'input[1]'.
/// ```
///
/// The crate always sends content input in the step form, so
/// [`with_content`](crate::InteractionBuilder::with_content) and
/// [`InteractionInput::Content`](crate::InteractionInput::Content) both work;
/// nothing needs wrapping by hand.
///
/// # Example
///
/// ```
/// use genai_rs::{Client, Content, VideoProcessing};
///
/// # fn example(client: &Client) {
/// // Clip a 5-second window and sample one frame per second.
/// let clipped = VideoProcessing::segment()
///     .with_start_offset("5s")
///     .with_end_offset("10s")
///     .with_fps(1.0)
///     .build();
///
/// let video = Content::video_uri("files/abc123", "video/mp4").with_processing(clipped);
///
/// let builder = client
///     .interaction()
///     .with_model(genai_rs::DEFAULT_MODEL)
///     .with_content(vec![Content::text("Describe this clip."), video]);
/// # let _ = builder;
/// # }
/// ```
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum VideoProcessing {
    /// Default frame sampling (wire: the bare string `"static"`).
    Static,
    /// Model-driven exploration of the video (wire: the bare string
    /// `"agentic"`).
    ///
    /// **Reports no video tokens.** It bills as `image`, in a quantity that
    /// varies run to run, which has made it the cheapest of the measured
    /// options, below even a clipped window. It once consumed the same count
    /// as [`Static`](Self::Static), so treat this as a moving figure (see
    /// [`VideoProcessing`]).
    Agentic,
    /// The API chooses the mode (wire: the bare string `"auto"`). It has
    /// measured the same video tokens as [`Static`](Self::Static).
    Auto,
    /// Static processing with an explicit segment window and/or frame rate
    /// (wire: `{"type": "static", ...}`).
    ///
    /// Build with [`VideoProcessing::segment()`].
    StaticSegment {
        /// Segment start time, as a decimal number of seconds with an `s`
        /// suffix (e.g. `"10.5s"`). Must be non-negative.
        start_offset: Option<String>,
        /// Segment end time, same format as `start_offset`. Must be greater
        /// than `start_offset` when both are set.
        end_offset: Option<String>,
        /// Video frame-rate sampling density.
        fps: Option<f64>,
        /// What of the video to read; unset, all of it.
        content_layers: Option<Vec<VideoLayer>>,
        /// Unmodeled keys of the object, kept for round trip (#491).
        extra: serde_json::Map<String, serde_json::Value>,
    },
    /// Unknown processing mode (for forward compatibility).
    ///
    /// The `processing_type` field contains the unrecognized mode string (or a
    /// descriptor for a non-string value), and `data` contains the full JSON
    /// value preserved for round-trip.
    Unknown {
        /// The unrecognized processing mode from the API.
        processing_type: String,
        /// The raw JSON value, preserved for debugging and round-trip.
        data: serde_json::Value,
    },
}

impl VideoProcessing {
    /// Starts building a [`StaticSegment`](Self::StaticSegment).
    ///
    /// # Example
    ///
    /// ```
    /// use genai_rs::VideoProcessing;
    ///
    /// let processing = VideoProcessing::segment().with_start_offset("5s").with_fps(2.0).build();
    /// ```
    #[must_use]
    pub const fn segment() -> VideoProcessingBuilder {
        VideoProcessingBuilder {
            start_offset: None,
            end_offset: None,
            fps: None,
            content_layers: None,
        }
    }

    /// Check if this is an unknown processing mode.
    #[must_use]
    pub const fn is_unknown(&self) -> bool {
        matches!(self, Self::Unknown { .. })
    }

    /// Returns the processing type name if this is an unknown mode.
    ///
    /// Returns `None` for known modes.
    #[must_use]
    pub fn unknown_processing_type(&self) -> Option<&str> {
        match self {
            Self::Unknown {
                processing_type, ..
            } => Some(processing_type),
            _ => None,
        }
    }

    /// Returns the raw JSON data if this is an unknown mode.
    ///
    /// Returns `None` for known modes.
    #[must_use]
    pub fn unknown_data(&self) -> Option<&serde_json::Value> {
        match self {
            Self::Unknown { data, .. } => Some(data),
            _ => None,
        }
    }
}

/// Builder for [`VideoProcessing::StaticSegment`].
///
/// Created by [`VideoProcessing::segment()`].
#[derive(Clone, Debug, Default)]
pub struct VideoProcessingBuilder {
    start_offset: Option<String>,
    end_offset: Option<String>,
    fps: Option<f64>,
    content_layers: Option<Vec<VideoLayer>>,
}

impl VideoProcessingBuilder {
    /// Sets the segment start time (e.g. `"10.5s"`).
    #[must_use]
    pub fn with_start_offset(mut self, start_offset: impl Into<String>) -> Self {
        self.start_offset = Some(start_offset.into());
        self
    }

    /// Sets the segment end time (e.g. `"30s"`).
    #[must_use]
    pub fn with_end_offset(mut self, end_offset: impl Into<String>) -> Self {
        self.end_offset = Some(end_offset.into());
        self
    }

    /// Sets the frame-rate sampling density.
    #[must_use]
    pub const fn with_fps(mut self, fps: f64) -> Self {
        self.fps = Some(fps);
        self
    }

    /// Reads only these parts of the video, such as its sound without its
    /// picture. Dropping the frames cuts the input tokens most.
    #[must_use]
    pub fn with_content_layers(mut self, layers: impl IntoIterator<Item = VideoLayer>) -> Self {
        self.content_layers = Some(layers.into_iter().collect());
        self
    }

    /// Builds the [`VideoProcessing::StaticSegment`].
    #[must_use]
    pub fn build(self) -> VideoProcessing {
        VideoProcessing::StaticSegment {
            start_offset: self.start_offset,
            end_offset: self.end_offset,
            fps: self.fps,
            content_layers: self.content_layers,
            extra: serde_json::Map::new(),
        }
    }
}

impl Serialize for VideoProcessing {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        match self {
            Self::Static => serializer.serialize_str("static"),
            Self::Agentic => serializer.serialize_str("agentic"),
            Self::Auto => serializer.serialize_str("auto"),
            Self::StaticSegment {
                start_offset,
                end_offset,
                fps,
                content_layers,
                extra,
            } => {
                let mut map = ModeledMap::tagged(serializer, "static")?;
                map.opt("start_offset", start_offset.as_ref())?;
                map.opt("end_offset", end_offset.as_ref())?;
                map.opt("fps", fps.as_ref())?;
                map.opt("content_layers", content_layers.as_ref())?;
                map.end(extra)
            }
            Self::Unknown { data, .. } => data.serialize(serializer),
        }
    }
}

/// Reads the `{"type": "static", ...}` object form.
fn read_segment(
    object: &serde_json::Map<String, serde_json::Value>,
) -> Result<VideoProcessing, serde_json::Error> {
    let mut f = WireFields::tagged(object);
    Ok(VideoProcessing::StaticSegment {
        start_offset: f.optional("start_offset")?,
        end_offset: f.optional("end_offset")?,
        fps: f.optional("fps")?,
        content_layers: f.optional("content_layers")?,
        extra: f.extra(),
    })
}

impl<'de> Deserialize<'de> for VideoProcessing {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        read_processing(
            deserializer,
            "VideoProcessing",
            |mode| match mode {
                "static" => Some(Self::Static),
                "agentic" => Some(Self::Agentic),
                "auto" => Some(Self::Auto),
                _ => None,
            },
            read_segment,
            |processing_type, data| Self::Unknown {
                processing_type,
                data,
            },
        )
    }
}

/// Reads a `processing` union: a bare mode string (`mode`), or a
/// `{"type": "static", ...}` object (`object`). Anything else, an object with
/// a field the crate cannot read included, is kept whole through `unknown`,
/// but for a field that strict mode rejects (an unknown layer), which fails
/// as it does in a `StepDelta`.
pub(super) fn read_processing<'de, D: serde::Deserializer<'de>, T>(
    deserializer: D,
    name: &str,
    mode: impl FnOnce(&str) -> Option<T>,
    object: impl FnOnce(&serde_json::Map<String, serde_json::Value>) -> Result<T, serde_json::Error>,
    unknown: impl FnOnce(String, serde_json::Value) -> T,
) -> Result<T, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;

    if let Some(text) = value.as_str() {
        if let Some(known) = mode(text) {
            return Ok(known);
        }
        tracing::warn!(
            "Encountered unknown {name} mode '{text}'. \
             This may indicate a new API feature. \
             The mode will be preserved in the Unknown variant."
        );
        return Ok(unknown(text.to_string(), value));
    }

    if let Some(fields) = value.as_object() {
        let processing_type = crate::wire_enum::unknown_tag(&value);
        let cause = if fields.get("type").and_then(serde_json::Value::as_str) == Some("static") {
            match object(fields) {
                Ok(known) => return Ok(known),
                Err(error) => {
                    #[cfg(genai_strict_unknown)]
                    if crate::wire_fields::Fallback::is_strict_cause(&error.to_string()) {
                        return Err(serde::de::Error::custom(format!(
                            "{name} has a field this crate cannot read: {error}"
                        )));
                    }
                    format!("a static object has a field this crate cannot read: {error}")
                }
            }
        } else {
            format!("unknown {name} object type '{processing_type}'")
        };
        tracing::warn!(
            "Keeping a processing object whole in {name}::Unknown: {cause}. \
             This may indicate a new API feature."
        );
        return Ok(unknown(processing_type, value));
    }

    let processing_type = crate::wire_enum::non_string_descriptor(&value);
    tracing::warn!("{name} received an unsupported value: {value}. Preserving in Unknown variant.");
    Ok(unknown(processing_type, value))
}

impl fmt::Display for VideoProcessing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Static | Self::StaticSegment { .. } => write!(f, "static"),
            Self::Agentic => write!(f, "agentic"),
            Self::Auto => write!(f, "auto"),
            Self::Unknown {
                processing_type, ..
            } => write!(f, "{processing_type}"),
        }
    }
}

#[cfg(test)]
#[path = "video_processing_tests.rs"]
mod tests;
