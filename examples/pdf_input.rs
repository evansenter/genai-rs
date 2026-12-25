//! Document input: PDFs, and plain-text files loaded from disk.
//!
//! `Content::document_data(base64, mime_type)` sends a document inline.
//! `document_from_file(path)` loads a `.pdf` as document content and a `.txt`
//! or `.md` file as text content: the API rejects `text/plain` and
//! `text/markdown` documents. Large or reused documents belong in the Files
//! API (`files_api`).
//!
//! `with_document_processing` reads part of a document. A PDF's text without
//! its page images costs far fewer input tokens.
//!
//! Run with: `cargo run --example pdf_input`

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "an example may stop on a missing key or a poisoned lock; the library may not"
)]

use genai_rs::{Client, Content, DocumentProcessing, PageLayer, PageOptions, document_from_file};
use std::env;
use std::error::Error;
use std::io::Write;

// A one-page PDF whose only text is "Hello World".
const SAMPLE_PDF_BASE64: &str = "JVBERi0xLjQKMSAwIG9iago8PCAvVHlwZSAvQ2F0YWxvZyAvUGFnZXMgMiAwIFIgPj4KZW5kb2JqCjIgMCBvYmoKPDwgL1R5cGUgL1BhZ2VzIC9LaWRzIFszIDAgUl0gL0NvdW50IDEgPj4KZW5kb2JqCjMgMCBvYmoKPDwgL1R5cGUgL1BhZ2UgL1BhcmVudCAyIDAgUiAvTWVkaWFCb3ggWzAgMCA3MiA3Ml0gL0NvbnRlbnRzIDQgMCBSIC9SZXNvdXJjZXMgPDwgPj4gPj4KZW5kb2JqCjQgMCBvYmoKPDwgL0xlbmd0aCA0NCA+PgpzdHJlYW0KQlQgL0YxIDEyIFRmIDEwIDUwIFRkIChIZWxsbyBXb3JsZCkgVGogRVQKZW5kc3RyZWFtCmVuZG9iagp4cmVmCjAgNQowMDAwMDAwMDAwIDY1NTM1IGYgCjAwMDAwMDAwMDkgMDAwMDAgbiAKMDAwMDAwMDA1OCAwMDAwMCBuIAowMDAwMDAwMTE1IDAwMDAwIG4gCjAwMDAwMDAyMjQgMDAwMDAgbiAKdHJhaWxlcgo8PCAvU2l6ZSA1IC9Sb290IDEgMCBSID4+CnN0YXJ0eHJlZgozMjAKJSVFT0Y=";

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let api_key = env::var("GEMINI_API_KEY").expect("GEMINI_API_KEY must be set");
    let client = Client::builder(api_key).build()?;
    let model = genai_rs::DEFAULT_MODEL;

    println!("--- PDF ---");
    let response = client
        .interaction()
        .with_model(model)
        .with_content(vec![
            Content::text("What text does this PDF contain?"),
            Content::document_data(SAMPLE_PDF_BASE64, "application/pdf"),
        ])
        .create()
        .await?;
    println!("{}\n", response.as_text().ok_or("no text in response")?);

    // The document stays in the stored conversation for follow-ups.
    let follow_up = client
        .interaction()
        .with_model(model)
        .with_previous_interaction(
            response
                .id
                .as_deref()
                .ok_or("stored interaction has no ID")?,
        )
        .with_text("How many pages does it have? Just the number.")
        .create()
        .await?;
    println!(
        "Pages: {}\n",
        follow_up.as_text().ok_or("no text in response")?
    );

    println!("--- PDF, text layer only ---");
    let text_only = client
        .interaction()
        .with_model(model)
        .with_content(vec![
            Content::text("What text does this PDF contain?"),
            Content::document_data(SAMPLE_PDF_BASE64, "application/pdf").with_document_processing(
                DocumentProcessing::pages(
                    PageOptions::new().with_content_layers([PageLayer::PageText]),
                ),
            ),
        ])
        .create()
        .await?;
    println!("{}", text_only.as_text().ok_or("no text in response")?);
    let whole = response.input_tokens().ok_or("no token count")?;
    let text = text_only.input_tokens().ok_or("no token count")?;
    println!("Input tokens: {text}, against {whole} for the whole page\n");
    if text >= whole {
        return Err("the text layer cost no less than the whole page".into());
    }

    println!("--- Plain-text file ---");
    let mut notes = tempfile::Builder::new().suffix(".txt").tempfile()?;
    writeln!(
        notes,
        "Release checklist: bump versions, tag, then watch the release workflow."
    )?;
    let document = document_from_file(notes.path()).await?;
    let response = client
        .interaction()
        .with_model(model)
        .with_content(vec![
            Content::text("What is the last step of this checklist? One short phrase."),
            document,
        ])
        .create()
        .await?;
    println!("{}", response.as_text().ok_or("no text in response")?);

    Ok(())
}
