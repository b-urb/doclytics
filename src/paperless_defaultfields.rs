use reqwest::Client;
use serde::de::StdError;
use crate::{extract_json_object, Document, Field, Mode};
use crate::llm_api::{generate_response, LlmClient};
use crate::paperless::{update_document_default_fields, update_document_fields, DefaultField, PaperlessDefaultFieldType};

 const ANSWER_INSTRUCTION: &'static str = "The result should be a only a non-nested one dimensional json array of correctly quoted strings and nothing else. The answer should start and end with the square bracket. The document is: ";
pub async fn extract_default_fields(llm: &LlmClient, model: &str, prompt_base: &String, client: &Client, fields: &Vec<DefaultField>, base_url: &str, document: &Document, mode: Mode, field_type: PaperlessDefaultFieldType) -> Option<Box<dyn StdError>> {
    let prompt = match field_type {
        PaperlessDefaultFieldType::Correspondent => format!("Determine possible correspondents from this document from the following available correspondents: {:?}, if none of these fit the document, create a maximum of one new one. The result should be a only a json array of string and nothing else. The answer should start and end with the square bracket. ", fields),
        PaperlessDefaultFieldType::Tag => format!("Determine the type of this document from the following available document types: {:?}, if none of these fit the document, create a new one. ", fields),
        PaperlessDefaultFieldType::DocumentType => format!("Determine the type of this document from the following available document types: {:?}, if none of these fit the document, create a new one. ", fields),
    };
    let prompt_with_document = prompt + &*ANSWER_INSTRUCTION + &*document.content;
    match generate_response(llm, &model.to_string(), prompt_with_document).await {
        Ok(res) => {
            // Log the response from the generate_response call
            slog_scope::debug!("LLM Response: {}", res);

            match extract_json_object(&res) {
                Ok(json_str) => {
                    // Log successful JSON extraction
                    slog_scope::debug!("Extracted JSON Object: {}", json_str);

                    match serde_json::from_str(&json_str) {
                        Ok(json) => update_document_default_fields(client, document, &fields, json, base_url, field_type, mode).await,
                        Err(e) => {
                            slog_scope::error!("Error parsing llm response json {}", e.to_string());
                            slog_scope::debug!("JSON String was: {}", & json_str);
                            Some(Box::new(e))
                        }
                    }
                }
                Err(e) => {
                    slog_scope::error ! ("{}", e);
                    None
                }
            }
        }
        Err(e) => {
            slog_scope::error ! ("Error generating llm response: {}", e);
            None
        }
    }
}
pub fn determine_if_type_exists(
    client: &Client,
    base_url: &str,
) {
    //TODO:  
}