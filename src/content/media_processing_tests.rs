//! `AudioProcessing`, `DocumentProcessing` and the layers of a video: the
//! wire forms the API takes, and what is kept of one the crate cannot read.

use serde_json::{Value, json};

use crate::*;

/// Reads `wire`, checks it is written back unchanged, and returns it.
fn round_trip<T: serde::Serialize + serde::de::DeserializeOwned>(wire: &Value) -> T {
    let read: T = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(serde_json::to_value(&read).unwrap(), *wire);
    read
}

#[test]
fn an_audio_window_is_a_static_object() {
    let wire = json!({"type": "static", "start_offset": "5s", "end_offset": "20.5s"});
    assert_eq!(
        round_trip::<AudioProcessing>(&wire),
        AudioProcessing::segment("5s", "20.5s")
    );
    assert_eq!(
        round_trip::<AudioProcessing>(&json!("static")),
        AudioProcessing::Static
    );
}

#[test]
fn page_options_are_written_under_page_options() {
    let wire = json!({
        "type": "static",
        "page_options": {"start_page": 2, "end_page": 3, "content_layers": ["page_text"]},
    });
    assert_eq!(
        round_trip::<DocumentProcessing>(&wire),
        DocumentProcessing::pages(
            PageOptions::new()
                .with_start_page(2)
                .with_end_page(3)
                .with_content_layers([PageLayer::PageText])
        )
    );
    assert_eq!(
        round_trip::<DocumentProcessing>(&json!("static")),
        DocumentProcessing::Static
    );
}

#[test]
fn spreadsheet_options_are_written_under_spreadsheet_options() {
    let wire = json!({
        "type": "static",
        "spreadsheet_options": {
            "sheet_index": 1,
            "visible_cells": "A1:B2",
            "content_layers": ["visual", "data", "formulas"],
        },
    });
    assert_eq!(
        round_trip::<DocumentProcessing>(&wire),
        DocumentProcessing::spreadsheet(
            SpreadsheetOptions::new()
                .with_sheet_index(1)
                .with_visible_cells("A1:B2")
                .with_content_layers([
                    SpreadsheetLayer::Visual,
                    SpreadsheetLayer::Data,
                    SpreadsheetLayer::Formulas,
                ])
        )
    );
}

#[test]
fn video_layers_are_part_of_the_segment() {
    let processing = VideoProcessing::segment()
        .with_content_layers([VideoLayer::Audio, VideoLayer::Transcript])
        .build();
    let wire = json!({"type": "static", "content_layers": ["audio", "transcript"]});
    assert_eq!(round_trip::<VideoProcessing>(&wire), processing);
}

#[test]
fn unmodeled_keys_survive_at_every_level() {
    round_trip::<AudioProcessing>(&json!({"type": "static", "future": 1}));
    round_trip::<DocumentProcessing>(&json!({
        "type": "static",
        "future": 1,
        "page_options": {"start_page": 1, "future": 2},
        "spreadsheet_options": {"sheet_index": 1, "future": 3},
    }));
}

/// A new mode, a new object type, a mistyped field and a value of another
/// kind are each kept whole.
#[test]
fn what_the_crate_cannot_read_is_kept_whole() {
    for (wire, tag) in [
        (json!("agentic"), "agentic"),
        (json!({"type": "dynamic", "x": 1}), "dynamic"),
        (
            json!({"type": "static", "start_offset": 5, "page_options": 7}),
            "static",
        ),
    ] {
        let audio: AudioProcessing = round_trip(&wire);
        assert!(audio.is_unknown());
        assert_eq!(audio.unknown_processing_type(), Some(tag));
        assert_eq!(audio.unknown_data(), Some(&wire));

        let document: DocumentProcessing = round_trip(&wire);
        assert!(document.is_unknown());
        assert_eq!(document.unknown_processing_type(), Some(tag));
        assert_eq!(document.unknown_data(), Some(&wire));
    }
    assert!(round_trip::<AudioProcessing>(&json!(3)).is_unknown());
    assert!(round_trip::<DocumentProcessing>(&json!(3)).is_unknown());
    assert_eq!(AudioProcessing::Static.unknown_data(), None);
    assert_eq!(DocumentProcessing::Static.unknown_processing_type(), None);
}

#[test]
fn the_setters_reach_their_own_content_only() {
    let audio = Content::audio_uri("files/a", "audio/wav")
        .with_audio_processing(AudioProcessing::segment("0s", "1s"));
    let wire = serde_json::to_value(&audio).unwrap();
    assert_eq!(wire["processing"]["end_offset"], "1s");
    assert_eq!(round_trip::<Content>(&wire), audio);

    let document = Content::document_uri("files/d", "application/pdf")
        .with_resolution(Resolution::Low)
        .with_document_processing(DocumentProcessing::pages(
            PageOptions::new().with_start_page(2),
        ));
    let wire = serde_json::to_value(&document).unwrap();
    assert_eq!(wire["resolution"], "low");
    assert_eq!(wire["processing"]["page_options"]["start_page"], 2);
    assert_eq!(round_trip::<Content>(&wire), document);

    let text = Content::text("hi");
    assert_eq!(
        text.clone().with_audio_processing(AudioProcessing::Static),
        text
    );
    assert_eq!(
        text.clone()
            .with_document_processing(DocumentProcessing::Static),
        text
    );
}
