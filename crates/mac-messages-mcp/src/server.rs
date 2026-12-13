use std::sync::Arc;

use rmcp::{
    ErrorData as McpError, ServerHandler,
    handler::server::router::tool::ToolRouter,
    handler::server::wrapper::Parameters,
    model::{
        Implementation, ListResourceTemplatesResult, PaginatedRequestParams,
        ReadResourceRequestParams, ReadResourceResponse, ReadResourceResult, ResourceContents,
        ResourceTemplate, ServerCapabilities, ServerConfig,
    },
    service::{RequestContext, RoleServer},
    tool, tool_handler, tool_router,
};
use schemars::JsonSchema;
use serde::Deserialize;

use crate::messages::{MessagesBridge, format_contacts_summary};

#[derive(Clone)]
pub struct MacMessagesServer {
    bridge: Arc<MessagesBridge>,
    tool_router: ToolRouter<Self>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct GetRecentMessagesArgs {
    /// Number of hours to look back (default: 24).
    #[serde(default)]
    pub hours: Option<i64>,
    /// Filter by contact name, phone number, email, or "contact:N" from previous ambiguous matches.
    #[serde(default)]
    pub contact: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SendMessageArgs {
    /// Phone number, email, contact name, "contact:N", or group chat ID from tool_get_chats.
    pub recipient: String,
    /// Message text to send.
    pub message: String,
    /// Set to true when sending to a group chat (uses chat ID directly without contact lookup).
    #[serde(default)]
    pub group_chat: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct FindContactArgs {
    /// Contact name or nickname to search for.
    pub name: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CheckImessageArgs {
    /// Phone number or email to check for iMessage availability.
    pub recipient: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct FuzzySearchMessagesArgs {
    /// Text to search for in messages.
    pub search_term: String,
    /// How many hours back to search (default: 24). Must be positive.
    #[serde(default)]
    pub hours: Option<i64>,
    /// Similarity threshold between 0.0 and 1.0 (default: 0.6). Lower is more lenient.
    #[serde(default)]
    pub threshold: Option<f64>,
}

const INSTRUCTIONS: &str = "A bridge for interacting with the macOS Messages app (reading chat.db messages, resolving AddressBook contacts, fuzzy searching message history, checking iMessage availability, and sending messages via AppleScript).";

#[tool_router(router = tool_router)]
impl MacMessagesServer {
    pub fn new(bridge: MessagesBridge) -> Self {
        Self {
            bridge: Arc::new(bridge),
            tool_router: Self::tool_router(),
        }
    }

    #[tool(
        name = "tool_get_recent_messages",
        description = "Get recent messages from the Messages app. Filter optionally by contact name, phone number, email, or 'contact:N' from a previous ambiguous match.",
        annotations(
            title = "Get recent messages",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn tool_get_recent_messages(
        &self,
        Parameters(args): Parameters<GetRecentMessagesArgs>,
    ) -> Result<String, String> {
        let hours = args.hours.unwrap_or(24);
        let contact = args.contact;
        let bridge = self.bridge.clone();
        tokio::task::spawn_blocking(move || bridge.get_recent_messages(hours, contact.as_deref()))
            .await
            .map_err(|err| format!("Task join error: {err}"))
    }

    #[tool(
        name = "tool_send_message",
        description = "Send a message using the macOS Messages app (iMessage with automatic SMS/RCS fallback for phone numbers). Use group_chat=true with a chat ID from tool_get_chats for group chats.",
        annotations(
            title = "Send message",
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    async fn tool_send_message(
        &self,
        Parameters(args): Parameters<SendMessageArgs>,
    ) -> Result<String, String> {
        let group_chat = args.group_chat.unwrap_or(false);
        let bridge = self.bridge.clone();
        tokio::task::spawn_blocking(move || {
            bridge.send_message(&args.recipient, &args.message, group_chat)
        })
        .await
        .map_err(|err| format!("Task join error: {err}"))
    }

    #[tool(
        name = "tool_find_contact",
        description = "Find a contact by name or nickname using token-based fuzzy matching.",
        annotations(
            title = "Find contact",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn tool_find_contact(
        &self,
        Parameters(args): Parameters<FindContactArgs>,
    ) -> Result<String, String> {
        let bridge = self.bridge.clone();
        let name = args.name;
        tokio::task::spawn_blocking(move || {
            let matches = bridge.find_contact_by_name(&name);
            if matches.is_empty() {
                return format!("No contacts found matching '{name}'.");
            }
            if matches.len() == 1 {
                let c = &matches[0];
                return format!(
                    "Found contact: {} ({}) with confidence {:.2}",
                    c.name, c.phone, c.score
                );
            }
            let mut lines = vec![format!(
                "Found {} contacts matching '{name}':",
                matches.len()
            )];
            for (i, c) in matches.iter().take(10).enumerate() {
                lines.push(format!(
                    "{}. {} ({}) - confidence {:.2}",
                    i + 1,
                    c.name,
                    c.phone,
                    c.score
                ));
            }
            if matches.len() > 10 {
                lines.push(format!("...and {} more.", matches.len() - 10));
            }
            lines.join("\n")
        })
        .await
        .map_err(|err| format!("Task join error: {err}"))
    }

    #[tool(
        name = "tool_check_db_access",
        description = "Diagnose macOS Messages chat.db access and Full Disk Access permissions.",
        annotations(
            title = "Check Messages DB access",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn tool_check_db_access(&self) -> Result<String, String> {
        let bridge = self.bridge.clone();
        tokio::task::spawn_blocking(move || bridge.check_messages_db_access())
            .await
            .map_err(|err| format!("Task join error: {err}"))
    }

    #[tool(
        name = "tool_check_contacts",
        description = "List a summary of available contacts cached from the macOS AddressBook.",
        annotations(
            title = "Check AddressBook contacts",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn tool_check_contacts(&self) -> Result<String, String> {
        let bridge = self.bridge.clone();
        tokio::task::spawn_blocking(move || {
            let contacts = bridge.get_cached_contacts();
            format_contacts_summary(&contacts)
        })
        .await
        .map_err(|err| format!("Task join error: {err}"))
    }

    #[tool(
        name = "tool_check_addressbook",
        description = "Diagnose macOS AddressBook database access and permissions.",
        annotations(
            title = "Check AddressBook access",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn tool_check_addressbook(&self) -> Result<String, String> {
        let bridge = self.bridge.clone();
        tokio::task::spawn_blocking(move || bridge.check_addressbook_access())
            .await
            .map_err(|err| format!("Task join error: {err}"))
    }

    #[tool(
        name = "tool_get_chats",
        description = "List available named group chats from the Messages app with their chat IDs.",
        annotations(
            title = "List group chats",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn tool_get_chats(&self) -> Result<String, String> {
        let bridge = self.bridge.clone();
        tokio::task::spawn_blocking(move || bridge.get_chats())
            .await
            .map_err(|err| format!("Task join error: {err}"))
    }

    #[tool(
        name = "tool_check_imessage_availability",
        description = "Check if a phone number or email has iMessage available based on Messages history.",
        annotations(
            title = "Check iMessage availability",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn tool_check_imessage_availability(
        &self,
        Parameters(args): Parameters<CheckImessageArgs>,
    ) -> Result<String, String> {
        let bridge = self.bridge.clone();
        let recipient = args.recipient;
        tokio::task::spawn_blocking(move || match bridge.check_imessage_availability(&recipient) {
            Ok(true) => {
                format!("{recipient} has iMessage available - messages will be sent via iMessage")
            }
            Ok(false) => {
                if recipient.chars().any(|c| c.is_ascii_digit()) {
                    format!(
                        "{recipient} does not have iMessage - messages will automatically fall back to SMS/RCS"
                    )
                } else {
                    format!(
                        "{recipient} does not have iMessage and SMS is not available for email addresses"
                    )
                }
            }
            Err(err) => format!("Error checking iMessage availability: {err}"),
        })
        .await
        .map_err(|err| format!("Task join error: {err}"))
    }

    #[tool(
        name = "tool_fuzzy_search_messages",
        description = "Fuzzy search for messages containing search_term within the last N hours, ranked by similarity score.",
        annotations(
            title = "Fuzzy search messages",
            read_only_hint = true,
            destructive_hint = false,
            idempotent_hint = true,
            open_world_hint = false
        )
    )]
    async fn tool_fuzzy_search_messages(
        &self,
        Parameters(args): Parameters<FuzzySearchMessagesArgs>,
    ) -> Result<String, String> {
        let hours = args.hours.unwrap_or(24);
        let threshold = args.threshold.unwrap_or(0.6);
        let bridge = self.bridge.clone();
        tokio::task::spawn_blocking(move || {
            bridge.fuzzy_search_messages(&args.search_term, hours, threshold)
        })
        .await
        .map_err(|err| format!("Task join error: {err}"))
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for MacMessagesServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_resources()
                .build(),
        )
        .with_server_info(Implementation::new(
            "mac-messages-mcp",
            env!("CARGO_PKG_VERSION"),
        ))
        .with_instructions(INSTRUCTIONS.to_string())
    }

    async fn list_resource_templates(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourceTemplatesResult, McpError> {
        Ok(ListResourceTemplatesResult::with_all_items(vec![
            ResourceTemplate::new("messages://recent/{hours}", "recent_messages")
                .with_description("Recent messages from the last N hours")
                .with_mime_type("text/plain"),
            ResourceTemplate::new("messages://contact/{contact}/{hours}", "contact_messages")
                .with_description("Recent messages for a specific contact over the last N hours")
                .with_mime_type("text/plain"),
        ]))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, McpError> {
        let uri = request.uri;
        let bridge = self.bridge.clone();

        if let Some(hours_str) = uri.strip_prefix("messages://recent/") {
            let hours: i64 = hours_str
                .parse()
                .map_err(|_| McpError::invalid_params("hours must be an integer", None))?;
            let text = tokio::task::spawn_blocking(move || bridge.get_recent_messages(hours, None))
                .await
                .map_err(|err| McpError::internal_error(err.to_string(), None))?;
            return Ok(ReadResourceResponse::Complete(ReadResourceResult::new(
                vec![ResourceContents::text(text, uri)],
            )));
        }

        if let Some(rest) = uri.strip_prefix("messages://contact/")
            && let Some((contact, hours_str)) = rest.rsplit_once('/')
        {
            let hours: i64 = hours_str
                .parse()
                .map_err(|_| McpError::invalid_params("hours must be an integer", None))?;
            let contact = contact.to_string();
            let text = tokio::task::spawn_blocking(move || {
                bridge.get_recent_messages(hours, Some(&contact))
            })
            .await
            .map_err(|err| McpError::internal_error(err.to_string(), None))?;
            return Ok(ReadResourceResponse::Complete(ReadResourceResult::new(
                vec![ResourceContents::text(text, uri)],
            )));
        }

        Err(McpError::resource_not_found(
            format!("Unsupported resource URI: {uri}"),
            None,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn registers_all_nine_mac_messages_tools() {
        let bridge = MessagesBridge::new(
            PathBuf::from("/nonexistent/chat.db"),
            PathBuf::from("/nonexistent/AddressBook"),
            false,
        );
        let server = MacMessagesServer::new(bridge);
        let names: Vec<String> = server
            .tool_router
            .list_all()
            .into_iter()
            .map(|t| t.name.to_string())
            .collect();
        assert_eq!(
            names,
            vec![
                "tool_check_addressbook",
                "tool_check_contacts",
                "tool_check_db_access",
                "tool_check_imessage_availability",
                "tool_find_contact",
                "tool_fuzzy_search_messages",
                "tool_get_chats",
                "tool_get_recent_messages",
                "tool_send_message",
            ]
        );
    }
}
