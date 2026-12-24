//! Reading part of an audio clip or a document: [`AudioProcessing`] and
//! [`DocumentProcessing`], the counterparts of
//! [`VideoProcessing`](super::VideoProcessing).

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::Content;
use super::video_processing::read_processing;
use crate::wire_enum::wire_enum;
use crate::wire_fields::{ModeledMap, WireFields};

wire_enum! {
    /// A part of a video the model reads
    /// ([`VideoProcessingBuilder::with_content_layers`](super::VideoProcessingBuilder::with_content_layers)).
    ///
    /// # Wire Format
    ///
    /// Serializes as lowercase strings: `"frames"`, `"audio"`, `"transcript"`.
    pub enum VideoLayer {
        /// The picture.
        Frames = "frames",
        /// The sound.
        Audio = "audio",
        /// The speech, as text.
        Transcript = "transcript",
    }
    unknown(layer_type, unknown_layer_type)
}

wire_enum! {
    /// A part of a page the model reads ([`PageOptions::with_content_layers`]).
    ///
    /// # Wire Format
    ///
    /// Serializes as snake_case strings: `"page_image"`, `"page_text"`.
    pub enum PageLayer {
        /// The page as a picture.
        PageImage = "page_image",
        /// The text in the page, which costs far fewer tokens.
        PageText = "page_text",
    }
    unknown(layer_type, unknown_layer_type)
}

wire_enum! {
    /// A part of a spreadsheet the model reads
    /// ([`SpreadsheetOptions::with_content_layers`]).
    ///
    /// # Wire Format
    ///
    /// Serializes as lowercase strings: `"visual"`, `"data"`, `"formulas"`.
    pub enum SpreadsheetLayer {
        /// The sheet as a picture.
        Visual = "visual",
        /// The cell values.
        Data = "data",
        /// The formulas behind the cells.
        Formulas = "formulas",
    }
    unknown(layer_type, unknown_layer_type)
}

/// How the model reads an audio clip (wire: `processing` on `audio` content).
///
/// Clipping to a window cuts the audio input tokens.
///
/// # Example
///
/// ```
/// use genai_rs::{AudioProcessing, Content};
///
/// let clip = Content::audio_uri("files/abc123", "audio/mp3")
///     .with_audio_processing(AudioProcessing::segment("5s", "20s"));
/// ```
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum AudioProcessing {
    /// The whole clip, as without `processing` (wire: `"static"`).
    Static,
    /// A window of the clip (wire: `{"type": "static", ...}`). Build one
    /// with [`AudioProcessing::segment`].
    StaticSegment {
        /// Where the window starts, in seconds with an `s` suffix
        /// (`"10.5s"`); unset, the start of the clip.
        start_offset: Option<String>,
        /// Where the window ends; unset, the end of the clip.
        end_offset: Option<String>,
        /// Unmodeled keys of the object, kept for round trip (#491).
        extra: Map<String, Value>,
    },
    /// Unknown processing mode, kept whole for forward compatibility.
    Unknown {
        /// The unrecognized mode, or a descriptor for a value that is not a
        /// string.
        processing_type: String,
        /// The raw JSON value.
        data: Value,
    },
}

impl AudioProcessing {
    /// The window from `start` to `end`, each in seconds with an `s` suffix
    /// (`"10.5s"`).
    #[must_use]
    pub fn segment(start: impl Into<String>, end: impl Into<String>) -> Self {
        Self::StaticSegment {
            start_offset: Some(start.into()),
            end_offset: Some(end.into()),
            extra: Map::new(),
        }
    }

    /// Whether this is an unknown processing mode.
    #[must_use]
    pub const fn is_unknown(&self) -> bool {
        matches!(self, Self::Unknown { .. })
    }

    /// The unrecognized mode, or `None` for a known one.
    #[must_use]
    pub fn unknown_processing_type(&self) -> Option<&str> {
        match self {
            Self::Unknown {
                processing_type, ..
            } => Some(processing_type),
            Self::Static | Self::StaticSegment { .. } => None,
        }
    }

    /// The raw JSON of an unknown mode, or `None` for a known one.
    #[must_use]
    pub fn unknown_data(&self) -> Option<&Value> {
        match self {
            Self::Unknown { data, .. } => Some(data),
            Self::Static | Self::StaticSegment { .. } => None,
        }
    }
}

impl Serialize for AudioProcessing {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Static => serializer.serialize_str("static"),
            Self::StaticSegment {
                start_offset,
                end_offset,
                extra,
            } => {
                let mut map = ModeledMap::tagged(serializer, "static")?;
                map.opt("start_offset", start_offset.as_ref())?;
                map.opt("end_offset", end_offset.as_ref())?;
                map.end(extra)
            }
            Self::Unknown { data, .. } => data.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for AudioProcessing {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        read_processing(
            deserializer,
            "AudioProcessing",
            |mode| (mode == "static").then_some(Self::Static),
            |object| {
                let mut f = WireFields::tagged(object);
                Ok(Self::StaticSegment {
                    start_offset: f.optional("start_offset")?,
                    end_offset: f.optional("end_offset")?,
                    extra: f.extra(),
                })
            },
            |processing_type, data| Self::Unknown {
                processing_type,
                data,
            },
        )
    }
}

/// How the model reads a document (wire: `processing` on `document` content).
///
/// Reading a few pages, or a page's text without its picture, cuts the input
/// tokens. [`PageOptions`] are for PDFs and [`SpreadsheetOptions`] for
/// workbooks: the API refuses either on the other kind, and both on a CSV
/// file.
///
/// # Example
///
/// ```
/// use genai_rs::{Content, DocumentProcessing, PageLayer, PageOptions, SpreadsheetOptions};
///
/// let chapter = Content::document_uri("files/abc123", "application/pdf")
///     .with_document_processing(DocumentProcessing::pages(
///         PageOptions::new()
///             .with_start_page(12)
///             .with_end_page(20)
///             .with_content_layers([PageLayer::PageText]),
///     ));
///
/// let totals = DocumentProcessing::spreadsheet(
///     SpreadsheetOptions::new().with_sheet_index(1).with_visible_cells("A1:C20"),
/// );
/// ```
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub enum DocumentProcessing {
    /// The whole document, as without `processing` (wire: `"static"`).
    Static,
    /// Part of the document (wire: `{"type": "static", ...}`). Build one with
    /// [`DocumentProcessing::pages`] or [`DocumentProcessing::spreadsheet`].
    StaticOptions {
        /// What to read of a PDF.
        page_options: Option<Box<PageOptions>>,
        /// What to read of a workbook.
        spreadsheet_options: Option<Box<SpreadsheetOptions>>,
        /// Unmodeled keys of the object, kept for round trip (#491).
        extra: Map<String, Value>,
    },
    /// Unknown processing mode, kept whole for forward compatibility.
    Unknown {
        /// The unrecognized mode, or a descriptor for a value that is not a
        /// string.
        processing_type: String,
        /// The raw JSON value.
        data: Value,
    },
}

impl DocumentProcessing {
    /// Reads the given part of a PDF.
    #[must_use]
    pub fn pages(options: PageOptions) -> Self {
        Self::StaticOptions {
            page_options: Some(Box::new(options)),
            spreadsheet_options: None,
            extra: Map::new(),
        }
    }

    /// Reads the given part of a workbook.
    #[must_use]
    pub fn spreadsheet(options: SpreadsheetOptions) -> Self {
        Self::StaticOptions {
            page_options: None,
            spreadsheet_options: Some(Box::new(options)),
            extra: Map::new(),
        }
    }

    /// Whether this is an unknown processing mode.
    #[must_use]
    pub const fn is_unknown(&self) -> bool {
        matches!(self, Self::Unknown { .. })
    }

    /// The unrecognized mode, or `None` for a known one.
    #[must_use]
    pub fn unknown_processing_type(&self) -> Option<&str> {
        match self {
            Self::Unknown {
                processing_type, ..
            } => Some(processing_type),
            Self::Static | Self::StaticOptions { .. } => None,
        }
    }

    /// The raw JSON of an unknown mode, or `None` for a known one.
    #[must_use]
    pub fn unknown_data(&self) -> Option<&Value> {
        match self {
            Self::Unknown { data, .. } => Some(data),
            Self::Static | Self::StaticOptions { .. } => None,
        }
    }
}

impl Serialize for DocumentProcessing {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Static => serializer.serialize_str("static"),
            Self::StaticOptions {
                page_options,
                spreadsheet_options,
                extra,
            } => {
                let mut map = ModeledMap::tagged(serializer, "static")?;
                map.opt("page_options", page_options.as_ref())?;
                map.opt("spreadsheet_options", spreadsheet_options.as_ref())?;
                map.end(extra)
            }
            Self::Unknown { data, .. } => data.serialize(serializer),
        }
    }
}

impl<'de> Deserialize<'de> for DocumentProcessing {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        read_processing(
            deserializer,
            "DocumentProcessing",
            |mode| (mode == "static").then_some(Self::Static),
            |object| {
                let mut f = WireFields::tagged(object);
                Ok(Self::StaticOptions {
                    page_options: f.optional("page_options")?,
                    spreadsheet_options: f.optional("spreadsheet_options")?,
                    extra: f.extra(),
                })
            },
            |processing_type, data| Self::Unknown {
                processing_type,
                data,
            },
        )
    }
}

/// Which pages of a PDF the model reads, and what of each
/// ([`DocumentProcessing::pages`]).
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
#[non_exhaustive]
pub struct PageOptions {
    /// The first page, counting from 1.
    pub start_page: Option<i32>,
    /// The last page, itself included.
    pub end_page: Option<i32>,
    /// What of each page to read; unset, the picture and the text.
    pub content_layers: Option<Vec<PageLayer>>,
    /// Fields not yet modeled, kept for round trip (Evergreen, #491). An
    /// entry named after a modeled field is not written.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl PageOptions {
    /// Every page, until narrowed.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Starts at this page, counting from 1.
    #[must_use]
    pub const fn with_start_page(mut self, page: i32) -> Self {
        self.start_page = Some(page);
        self
    }

    /// Stops after this page.
    #[must_use]
    pub const fn with_end_page(mut self, page: i32) -> Self {
        self.end_page = Some(page);
        self
    }

    /// Reads only these parts of each page.
    #[must_use]
    pub fn with_content_layers(mut self, layers: impl IntoIterator<Item = PageLayer>) -> Self {
        self.content_layers = Some(layers.into_iter().collect());
        self
    }
}

impl Serialize for PageOptions {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let Self {
            start_page,
            end_page,
            content_layers,
            extra,
        } = self;
        let mut map = ModeledMap::untagged(serializer)?;
        map.opt("start_page", start_page.as_ref())?;
        map.opt("end_page", end_page.as_ref())?;
        map.opt("content_layers", content_layers.as_ref())?;
        map.end(extra)
    }
}

/// Which cells of a workbook the model reads, and what of them
/// ([`DocumentProcessing::spreadsheet`]).
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
#[non_exhaustive]
pub struct SpreadsheetOptions {
    /// The one sheet to read, counting from 1; unset, every sheet.
    pub sheet_index: Option<i32>,
    /// The range to read, as `"A1:C20"`. Without a `sheet_index` it applies
    /// to every sheet.
    pub visible_cells: Option<String>,
    /// What to read; unset, the data and the formulas.
    pub content_layers: Option<Vec<SpreadsheetLayer>>,
    /// Fields not yet modeled, kept for round trip (Evergreen, #491). An
    /// entry named after a modeled field is not written.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl SpreadsheetOptions {
    /// Every cell of every sheet, until narrowed.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Reads only this sheet, counting from 1.
    #[must_use]
    pub const fn with_sheet_index(mut self, sheet: i32) -> Self {
        self.sheet_index = Some(sheet);
        self
    }

    /// Reads only this range, as `"A1:C20"`.
    #[must_use]
    pub fn with_visible_cells(mut self, range: impl Into<String>) -> Self {
        self.visible_cells = Some(range.into());
        self
    }

    /// Reads only these parts of the cells.
    #[must_use]
    pub fn with_content_layers(
        mut self,
        layers: impl IntoIterator<Item = SpreadsheetLayer>,
    ) -> Self {
        self.content_layers = Some(layers.into_iter().collect());
        self
    }
}

impl Serialize for SpreadsheetOptions {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let Self {
            sheet_index,
            visible_cells,
            content_layers,
            extra,
        } = self;
        let mut map = ModeledMap::untagged(serializer)?;
        map.opt("sheet_index", sheet_index.as_ref())?;
        map.opt("visible_cells", visible_cells.as_ref())?;
        map.opt("content_layers", content_layers.as_ref())?;
        map.end(extra)
    }
}

impl Content {
    /// Sets how the model reads this audio clip. Other content is returned
    /// unchanged with a warning.
    #[must_use]
    pub fn with_audio_processing(mut self, processing: AudioProcessing) -> Self {
        if let Self::Audio { processing: p, .. } = &mut self {
            *p = Some(processing);
        } else {
            tracing::warn!("with_audio_processing() called on non-audio content; ignoring.");
        }
        self
    }

    /// Sets which part of this document the model reads. Other content is
    /// returned unchanged with a warning.
    #[must_use]
    pub fn with_document_processing(mut self, processing: DocumentProcessing) -> Self {
        if let Self::Document { processing: p, .. } = &mut self {
            *p = Some(processing);
        } else {
            tracing::warn!("with_document_processing() called on non-document content; ignoring.");
        }
        self
    }
}

#[cfg(test)]
#[path = "media_processing_tests.rs"]
mod tests;
