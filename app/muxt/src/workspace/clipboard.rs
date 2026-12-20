//! Clipboard operations, paste confirmation, and terminal link handling.
use super::*;

impl TerminalWorkspace {
    pub(super) fn copy_selection(&mut self, cx: &mut Context<Self>) {
        let copied = self
            .active_pane()
            .is_some_and(|pane| pane.model.borrow().copy_selection_to_clipboard(cx));
        self.status = SharedString::from(if copied {
            "Copied selection"
        } else {
            "Nothing selected"
        });
        cx.notify();
    }

    pub(super) fn paste_clipboard(&mut self, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) else {
            return;
        };
        if text.len() > muxt_terminal::MAX_TERMINAL_PASTE_BYTES {
            self.status = "Paste exceeds the 1 MiB limit; paste a smaller selection".into();
            cx.notify();
            return;
        }
        let Some(pane_id) = self.active_pane().map(|pane| pane.id.clone()) else {
            return;
        };
        if paste_requires_confirmation(&text, self.settings.confirm_multiline_paste) {
            self.pending_confirmation = Some(PendingConfirmation::Paste { pane_id, text });
            cx.notify();
        } else {
            self.paste_text(&pane_id, &text, cx);
        }
    }

    pub(super) fn paste_text(
        &mut self,
        pane_id: &SharedString,
        text: &str,
        cx: &mut Context<Self>,
    ) {
        // The foreground application can change paste mode while confirmation
        // is open. Encode for the original pane's current mode only on approval.
        let payload = self
            .panes
            .iter()
            .find(|pane| &pane.id == pane_id)
            .map(|pane| PaneInput {
                pane_id: pane.id.clone(),
                bytes: pane.model.borrow().paste_bytes(text),
            });
        if let Some(payload) = payload {
            self.write_input(&payload, cx);
        }
    }

    pub(super) fn selected_text(&self) -> Option<String> {
        self.active_pane()
            .and_then(|pane| pane.model.borrow().selected_text())
            .filter(|text| !text.is_empty())
    }

    pub(super) fn open_selected_link(&mut self, cx: &mut Context<Self>) {
        let target = self.active_link_target();
        let working_directory = self
            .active_pane()
            .and_then(|pane| pane.working_directory.as_deref());
        match target {
            Some(target) if validated_http_url(&target).is_some() => {
                let url = validated_http_url(&target).unwrap_or_default();
                cx.open_url(&url);
                self.status = SharedString::from("Opened selected link");
            }
            Some(target) if validated_mailto_url(&target).is_some() => {
                self.pending_confirmation =
                    validated_mailto_url(&target).map(PendingConfirmation::OpenLink);
            }
            Some(target) if validated_file_url(&target, working_directory).is_some() => {
                self.pending_confirmation = validated_file_url(&target, working_directory)
                    .map(PendingConfirmation::OpenLink);
            }
            None => {
                self.status =
                    SharedString::from("Invalid link: select one complete URL or file path first");
            }
            Some(_) => {
                self.status = SharedString::from("Invalid or unavailable external target");
            }
        }
        cx.notify();
    }

    pub(super) fn copy_selected_link(&mut self, cx: &mut Context<Self>) {
        let target = self.active_link_target();
        let working_directory = self
            .active_pane()
            .and_then(|pane| pane.working_directory.as_deref());
        match target {
            Some(target)
                if validated_http_url(&target).is_some()
                    || validated_mailto_url(&target).is_some()
                    || validated_file_url(&target, working_directory).is_some() =>
            {
                cx.write_to_clipboard(ClipboardItem::new_string(target));
                self.status = SharedString::from("Copied selected link");
            }
            _ => {
                self.status =
                    SharedString::from("Invalid link: select one complete URL or file path first");
            }
        }
        cx.notify();
    }

    pub(super) fn activate_osc_link(&mut self, link: &PaneLink, cx: &mut Context<Self>) {
        if let Some(url) = validated_http_url(&link.uri) {
            cx.open_url(&url);
            self.status = SharedString::from("Opened terminal link");
        } else if let Some(url) = validated_mailto_url(&link.uri) {
            self.pending_confirmation = Some(PendingConfirmation::OpenLink(url));
        } else if let Some(url) = validated_file_url(
            &link.uri,
            self.active_pane()
                .and_then(|pane| pane.working_directory.as_deref()),
        ) {
            self.pending_confirmation = Some(PendingConfirmation::OpenLink(url));
        } else {
            self.status = SharedString::from(
                "Invalid link: only HTTP, HTTPS, and confirmed mail or file targets are supported",
            );
        }
        cx.notify();
    }

    fn active_link_target(&self) -> Option<String> {
        self.hovered_link
            .as_ref()
            .filter(|link| link.pane_id == self.active_pane_id)
            .map(|link| link.uri.to_string())
            .or_else(|| self.selected_text())
    }

    pub(super) fn update_hovered_link(&mut self, hover: &PaneLinkHover, cx: &mut Context<Self>) {
        let next = hover.uri.as_ref().map(|uri| PaneLink {
            pane_id: hover.pane_id.clone(),
            uri: uri.clone(),
        });
        if self
            .hovered_link
            .as_ref()
            .map(|link| (&link.pane_id, &link.uri))
            != next.as_ref().map(|link| (&link.pane_id, &link.uri))
        {
            self.hovered_link = next;
            cx.notify();
        }
    }
}

pub(super) fn paste_preview(title: &str, text: &str) -> String {
    // Escape controls so a clipboard cannot disguise the confirmation prompt.
    let mut preview = String::new();
    let mut characters = text.chars();
    for character in characters.by_ref().take(240) {
        if character.is_control()
            || matches!(character, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        {
            preview.extend(character.escape_default());
        } else {
            preview.push(character);
        }
    }
    if characters.next().is_some() {
        preview.push('…');
    }
    let title: String = title.chars().filter(|c| !c.is_control()).take(80).collect();
    format!("Destination: {title}\n{} bytes\n\n{preview}", text.len())
}

pub(super) fn paste_requires_confirmation(text: &str, confirm_multiline: bool) -> bool {
    confirm_multiline && text.contains(['\r', '\n'])
}

pub(super) fn validated_http_url(selection: &str) -> Option<String> {
    let candidate = selection.trim();
    if candidate.is_empty()
        || candidate.len() > 2048
        || candidate.chars().any(char::is_whitespace)
        || candidate.chars().any(char::is_control)
    {
        return None;
    }
    let scheme_length = if candidate
        .get(..7)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("http://"))
    {
        7
    } else if candidate
        .get(..8)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://"))
    {
        8
    } else {
        return None;
    };
    let authority = candidate[scheme_length..]
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let host = if let Some(bracketed) = authority.strip_prefix('[') {
        let (host, suffix) = bracketed.split_once(']')?;
        if !suffix.is_empty()
            && (!suffix.starts_with(':')
                || suffix[1..].is_empty()
                || !suffix[1..]
                    .chars()
                    .all(|character| character.is_ascii_digit()))
        {
            return None;
        }
        host
    } else if let Some((host, port)) = authority.split_once(':') {
        if port.is_empty()
            || !port.chars().all(|character| character.is_ascii_digit())
            || host.contains(':')
        {
            return None;
        }
        host
    } else {
        authority
    };
    if host.is_empty()
        || host.starts_with('.')
        || host.ends_with('.')
        || !host
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || ".-:".contains(character))
    {
        return None;
    }
    Some(candidate.to_string())
}

pub(super) fn validated_mailto_url(selection: &str) -> Option<String> {
    let candidate = selection.trim();
    if candidate.is_empty()
        || candidate.len() > 2048
        || candidate.chars().any(char::is_whitespace)
        || candidate.chars().any(char::is_control)
        || !candidate
            .get(..7)
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case("mailto:"))
    {
        return None;
    }
    let lower = candidate.to_ascii_lowercase();
    if lower.contains("%0a") || lower.contains("%0d") {
        return None;
    }
    let address = candidate[7..].split('?').next().unwrap_or_default();
    if address.is_empty() || address.contains('/') || !address.contains('@') {
        return None;
    }
    Some(candidate.to_string())
}

pub(super) fn validated_file_url(
    selection: &str,
    working_directory: Option<&Path>,
) -> Option<String> {
    let candidate = selection.trim();
    if candidate.is_empty() || candidate.len() > 4096 || candidate.chars().any(char::is_control) {
        return None;
    }
    let path = if candidate.starts_with("file:") {
        let url = url::Url::parse(candidate).ok()?;
        if url.query().is_some() || url.fragment().is_some() {
            return None;
        }
        url.to_file_path().ok()?
    } else if let Some(suffix) = candidate.strip_prefix("~/") {
        platform_home_directory()?.join(suffix)
    } else {
        let path = PathBuf::from(candidate);
        if path.is_absolute() {
            path
        } else {
            working_directory?.join(path)
        }
    };
    let path = path.canonicalize().ok()?;
    url::Url::from_file_path(path).ok().map(Into::into)
}
