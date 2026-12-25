//! Live tests for reading part of a document, an audio clip or a video:
//! each option must cost fewer input tokens than the whole, which an option
//! the API ignored would not.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable,
    clippy::todo,
    clippy::unimplemented,
    reason = "a test reports a failure by panicking"
)]

mod common;

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use common::{
    SAMPLE_YOUTUBE_VIDEO_URL, assert_stored, extended_test_timeout, get_client, stored_echo,
    with_timeout,
};
use genai_rs::{
    AudioProcessing, Client, Content, DocumentProcessing, PageLayer, PageOptions, Resolution,
    SpreadsheetLayer, SpreadsheetOptions, VideoLayer, VideoProcessing,
};

/// A workbook of two sheets. `First` has Paris, Oslo and Lima in A1:A3,
/// `=40+2` in B1, and `cold` and `mild` under it; `Second` has Tokyo and
/// Cairo in A1:A2, `warm` and `hot` in B1:B2.
const WORKBOOK_BASE64: &str = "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";
const WORKBOOK_MIME: &str = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";

/// A PDF with one word on each page.
fn pdf(words: &[&str]) -> String {
    let kids: Vec<String> = (0..words.len())
        .map(|i| format!("{} 0 R", 4 + 2 * i))
        .collect();
    let mut objects = vec![
        "<</Type/Catalog/Pages 2 0 R>>".to_string(),
        format!(
            "<</Type/Pages/Kids[{}]/Count {}>>",
            kids.join(" "),
            words.len()
        ),
        "<</Type/Font/Subtype/Type1/BaseFont/Helvetica>>".to_string(),
    ];
    for (i, word) in words.iter().enumerate() {
        let text = format!("BT /F1 40 Tf 72 600 Td ({word}) Tj ET");
        objects.push(format!(
            "<</Type/Page/Parent 2 0 R/MediaBox[0 0 612 792]\
             /Resources<</Font<</F1 3 0 R>>>>/Contents {} 0 R>>",
            5 + 2 * i
        ));
        objects.push(format!(
            "<</Length {}>>stream\n{text}\nendstream",
            text.len()
        ));
    }
    let mut out = "%PDF-1.4\n".to_string();
    let mut table = String::new();
    for (i, object) in objects.iter().enumerate() {
        table += &format!("{:010} 00000 n \n", out.len());
        out += &format!("{} 0 obj\n{object}\nendobj\n", i + 1);
    }
    let start = out.len();
    let size = objects.len() + 1;
    out += &format!(
        "xref\n0 {size}\n0000000000 65535 f \n{table}\
         trailer<</Size {size}/Root 1 0 R>>\nstartxref\n{start}\n%%EOF"
    );
    BASE64_STANDARD.encode(out)
}

/// A tone of `seconds`, as a 16-bit mono WAV at 8 kHz.
fn tone(seconds: u32) -> String {
    const RATE: u32 = 8000;
    let samples = RATE * seconds;
    let mut wav = Vec::new();
    wav.extend(b"RIFF");
    wav.extend((36 + samples * 2).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16u32.to_le_bytes());
    wav.extend(1u16.to_le_bytes());
    wav.extend(1u16.to_le_bytes());
    wav.extend(RATE.to_le_bytes());
    wav.extend((RATE * 2).to_le_bytes());
    wav.extend(2u16.to_le_bytes());
    wav.extend(16u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend((samples * 2).to_le_bytes());
    for i in 0..samples {
        // A square wave of 400 Hz.
        let level: i16 = if (i / 10) % 2 == 0 { 6000 } else { -6000 };
        wav.extend(level.to_le_bytes());
    }
    BASE64_STANDARD.encode(wav)
}

/// The answer to `question` about `content`, and the input tokens it cost.
async fn ask(client: &Client, content: Content, question: &str) -> (String, u32) {
    let label = content_processing(&content).to_string();
    let response = client
        .interaction()
        .with_model(genai_rs::DEFAULT_MODEL)
        .with_content(vec![content, Content::text(question)])
        .with_store_disabled()
        .create()
        .await
        .unwrap_or_else(|e| panic!("request with {label} failed: {e:?}"));
    let tokens = response
        .usage
        .as_ref()
        .and_then(|usage| usage.total_input_tokens)
        .unwrap_or_else(|| panic!("no input tokens reported with {label}"));
    let answer = response.as_text().unwrap_or_default().to_string();
    println!("{label}: {tokens} tokens, {answer:?}");
    (answer, tokens)
}

/// What the request asked for, without the file's data.
fn content_processing(content: &Content) -> serde_json::Value {
    let mut value = serde_json::to_value(content).unwrap();
    value.as_object_mut().unwrap().remove("data");
    value
}

#[tokio::test]
#[ignore = "Requires API key"]
async fn test_pdf_pages_layers_and_resolution_cut_tokens() {
    let Some(client) = get_client() else {
        println!("Skipping: GEMINI_API_KEY not set");
        return;
    };

    with_timeout(extended_test_timeout(), async {
        let question = "List the words printed in this document, and nothing else.";
        let whole = Content::document_data(pdf(&["ALPHA", "BRAVO", "CHARLIE"]), "application/pdf");
        let page_two = whole
            .clone()
            .with_document_processing(DocumentProcessing::pages(
                PageOptions::new().with_start_page(2).with_end_page(2),
            ));
        let text_only = whole
            .clone()
            .with_document_processing(DocumentProcessing::pages(
                PageOptions::new().with_content_layers([PageLayer::PageText]),
            ));
        let low = whole.clone().with_resolution(Resolution::Low);

        let ((_, whole), (page_two, page_two_tokens), (text, text_tokens), (_, low_tokens)) = tokio::join!(
            ask(&client, whole, question),
            ask(&client, page_two, question),
            ask(&client, text_only, question),
            ask(&client, low, question),
        );

        assert!(page_two.contains("BRAVO"), "{page_two:?}");
        assert!(page_two_tokens < whole, "{page_two_tokens} vs {whole}");
        assert!(text.contains("CHARLIE"), "{text:?}");
        assert!(text_tokens < page_two_tokens, "{text_tokens} vs {page_two_tokens}");
        assert!(low_tokens < whole, "{low_tokens} vs {whole}");
    })
    .await;
}

#[tokio::test]
#[ignore = "Requires API key"]
async fn test_spreadsheet_options_pick_the_cells() {
    let Some(client) = get_client() else {
        println!("Skipping: GEMINI_API_KEY not set");
        return;
    };

    with_timeout(extended_test_timeout(), async {
        let question = "Write out every cell value and formula you can see, and nothing else.";
        let workbook = |options| {
            Content::document_data(WORKBOOK_BASE64, WORKBOOK_MIME)
                .with_document_processing(DocumentProcessing::spreadsheet(options))
        };
        let (
            (_, whole),
            (second, second_tokens),
            (cells, cells_tokens),
            (formulas, formulas_tokens),
        ) = tokio::join!(
            ask(
                &client,
                Content::document_data(WORKBOOK_BASE64, WORKBOOK_MIME),
                question
            ),
            ask(
                &client,
                workbook(SpreadsheetOptions::new().with_sheet_index(2)),
                question
            ),
            ask(
                &client,
                workbook(
                    SpreadsheetOptions::new()
                        .with_sheet_index(1)
                        .with_visible_cells("A1:A2")
                ),
                question
            ),
            ask(
                &client,
                workbook(
                    SpreadsheetOptions::new().with_content_layers([SpreadsheetLayer::Formulas])
                ),
                question
            ),
        );

        assert!(second.contains("Tokyo"), "{second:?}");
        assert!(cells.contains("Oslo"), "{cells:?}");
        assert!(formulas.contains("40+2"), "{formulas:?}");
        for (part, tokens) in [
            ("sheet 2", second_tokens),
            ("A1:A2", cells_tokens),
            ("formulas", formulas_tokens),
        ] {
            assert!(tokens < whole, "{part}: {tokens} vs {whole}");
        }
    })
    .await;
}

#[tokio::test]
#[ignore = "Requires API key"]
async fn test_audio_window_cuts_tokens() {
    let Some(client) = get_client() else {
        println!("Skipping: GEMINI_API_KEY not set");
        return;
    };

    with_timeout(extended_test_timeout(), async {
        let question = "Is this a tone or speech? One word.";
        let whole = Content::audio_data(tone(20), "audio/wav");
        let window = whole
            .clone()
            .with_audio_processing(AudioProcessing::segment("2s", "5s"));
        let ((_, whole), (_, window)) = tokio::join!(
            ask(&client, whole, question),
            ask(&client, window, question)
        );
        assert!(window < whole, "{window} vs {whole}");
    })
    .await;
}

#[tokio::test]
#[ignore = "Requires API key"]
async fn test_video_layers_cut_tokens() {
    let Some(client) = get_client() else {
        println!("Skipping: GEMINI_API_KEY not set");
        return;
    };

    with_timeout(extended_test_timeout(), async {
        let question = "What is this? Five words.";
        let video = |processing: VideoProcessing| {
            Content::video_uri(SAMPLE_YOUTUBE_VIDEO_URL, "video/mp4").with_processing(processing)
        };
        let window = || {
            VideoProcessing::segment()
                .with_start_offset("0s")
                .with_end_offset("20s")
        };
        let ((_, whole), (_, sound)) = tokio::join!(
            ask(&client, video(window().build()), question),
            ask(
                &client,
                video(window().with_content_layers([VideoLayer::Audio]).build()),
                question
            ),
        );
        assert!(sound < whole, "{sound} vs {whole}");
    })
    .await;
}

/// A stored interaction serves the options back, so replayed history keeps
/// them.
#[tokio::test]
#[ignore = "Requires API key"]
async fn test_document_processing_is_stored_as_sent() {
    let Some(client) = get_client() else {
        println!("Skipping: GEMINI_API_KEY not set");
        return;
    };

    with_timeout(extended_test_timeout(), async {
        let processing = DocumentProcessing::pages(
            PageOptions::new()
                .with_start_page(1)
                .with_end_page(2)
                .with_content_layers([PageLayer::PageImage, PageLayer::PageText]),
        );
        let sent = serde_json::to_value(&processing).unwrap();
        let response = client
            .interaction()
            .with_model(genai_rs::DEFAULT_MODEL)
            .with_content(vec![
                Content::document_data(pdf(&["ALPHA", "BRAVO"]), "application/pdf")
                    .with_document_processing(processing),
                Content::text("How many words are printed here? Just the number."),
            ])
            .create()
            .await
            .expect("a request with page options failed");
        let id = response.id.expect("a stored interaction's id");
        let stored = stored_echo(&client, &id, "/input/0/content/0/processing").await;
        client
            .interactions()
            .delete(&id)
            .await
            .expect("deleting the interaction failed");
        assert_stored("processing", &sent, stored);
    })
    .await;
}
