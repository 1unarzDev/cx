//! Task replies for session discovery, creation, adoption and command panels.
use super::*;

impl App {
    pub(in crate::ui) fn apply_session_reply(&mut self, reply: Reply, value: Value) {
        match reply.op {
            Operation::Info => {
                let previous = if matches!(self.dialog, Some(Dialog::SessionChooser(d, _)) if d == reply.device)
                {
                    self.host_session_choices(reply.device)
                        .get(self.dialog_selected)
                        .map(|choice| choice.provider.to_string())
                } else if matches!(self.dialog, Some(Dialog::Provider(d, _)) if d == reply.device) {
                    let mut choices = vec!["shell".to_string()];
                    if let Some((available, _)) = self.providers.get(&reply.device) {
                        choices.extend(
                            crate::model::AGENTS
                                .iter()
                                .filter(|a| available.iter().any(|v| v == a.id))
                                .map(|a| a.id.to_string()),
                        );
                    }
                    choices.get(self.dialog_selected).cloned()
                } else {
                    None
                };
                // Agents, and every capability string (`name-v1`): a hand-kept list
                // here once dropped the ones checked elsewhere (rename, recent folders,
                // stopping outside terminals, rebuilds), which then never worked.
                let available = value["capabilities"]
                    .as_array()
                    .map(|caps| {
                        caps.iter()
                            .filter_map(Value::as_str)
                            .filter(|p| crate::model::agent(p).is_some() || capability_name(p))
                            .take(256)
                            .map(str::to_owned)
                            .collect()
                    })
                    .unwrap_or_default();
                let adopt = |caps: &Vec<String>| caps.iter().any(|c| c == "adopt-session-v1");
                // Outside terminals are listed as soon as the device says it can move them,
                // not at the next fleet refresh.
                let first_adopt = adopt(&available)
                    && !self
                        .providers
                        .get(&reply.device)
                        .is_some_and(|(caps, _)| adopt(caps));
                match value["adoption_unavailable"].as_str() {
                    Some(why) => {
                        self.adoption_unavailable
                            .insert(reply.device, safe_text(why));
                    }
                    None => {
                        self.adoption_unavailable.remove(&reply.device);
                    }
                }
                if available.iter().any(|c| c == "claude-accounts-v1") {
                    let names: Vec<String> = value["claude_accounts"]
                        .as_array()
                        .map(|v| {
                            v.iter()
                                .filter_map(Value::as_str)
                                .filter(|n| crate::sessions::valid_account_name(n))
                                .take(16)
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default();
                    let default = value["claude_account_default"]
                        .as_str()
                        .filter(|n| names.iter().any(|x| x == n))
                        .map(str::to_owned);
                    self.claude_accounts.insert(reply.device, (names, default));
                } else {
                    self.claude_accounts.remove(&reply.device);
                }
                self.providers
                    .insert(reply.device, (available, transport::now()));
                // (Its listing may have come first: its pins show now, not at the next.)
                if self.work[reply.device].fetched > 0 {
                    self.sync_device_pins(reply.device);
                }
                self.resume_pending_launch(reply.device, true);
                if first_adopt {
                    self.request_externals(reply.device);
                }
                if self
                    .pending_adoption
                    .as_ref()
                    .is_some_and(|(d, _, _)| d.id == self.devices[reply.device].id)
                {
                    let (device, session, started) = self.pending_adoption.take().unwrap();
                    if device.target == self.devices[reply.device].target
                        && started.elapsed() < Duration::from_secs(12)
                        && self.work[reply.device].sessions.iter().any(|s| {
                            workspaces::runtime_key(s) == workspaces::runtime_key(&session)
                        })
                    {
                        self.adopt_external_session(reply.device, session);
                    }
                }
                if let Some(Dialog::ContainerProvider(d, scope)) = self.dialog.clone() {
                    if d == reply.device {
                        self.check_container_profiles(d, &scope);
                    }
                }
                if matches!(self.dialog, Some(Dialog::SessionChooser(d, _)) if d == reply.device) {
                    self.dialog_selected = previous
                        .as_ref()
                        .and_then(|provider| {
                            self.host_session_choices(reply.device)
                                .iter()
                                .position(|choice| choice.provider == provider)
                        })
                        .unwrap_or(0);
                }
                if matches!(self.dialog, Some(Dialog::Provider(d, _)) if d == reply.device) {
                    self.dialog_selected = previous
                        .and_then(|provider| {
                            self.provider_choices(reply.device)
                                .iter()
                                .position(|p| *p == provider)
                        })
                        .unwrap_or(0);
                }
                if self
                    .providers
                    .get(&reply.device)
                    .is_some_and(|(caps, _)| caps.iter().any(|c| c == "pdf-pages-v1"))
                    && self.browser.as_ref().is_some_and(|b| {
                        b.device == reply.device
                            && b.preview_pending_page.is_none()
                            && b.preview_rich.as_ref().is_some_and(|p| {
                                p.kind == "pdf"
                                    && b.preview_requested_page > 0
                                    && b.preview_requested_page != p.page
                            })
                    })
                {
                    self.start_pdf_page_request();
                }
            }
            Operation::Sessions => {
                let selected_identity = self
                    .selected_session()
                    .map(|(d, s)| (d, workspaces::runtime_key(&s)));
                let data = if value.is_array() {
                    value.clone()
                } else {
                    value.get("sessions").cloned().unwrap_or(Value::Null)
                };
                match serde_json::from_value::<Vec<Session>>(data) {
                    Ok(mut s) => {
                        s.retain(|n| !self.is_stopping(reply.device, n));
                        // Managed sessions this listing no longer has have ended (not
                        // on the first listing: the cached list may be from long ago).
                        if self.work[reply.device].fetched > 0 {
                            let gone: Vec<Session> = self.work[reply.device]
                                .sessions
                                .iter()
                                .filter(|o| {
                                    !is_discovered_external(o)
                                        && !s.iter().any(|n| {
                                            workspaces::runtime_key(n) == workspaces::runtime_key(o)
                                        })
                                })
                                .cloned()
                                .collect();
                            self.note_ended(reply.device, gone);
                        }
                        // Keep discovered external terminals (a separate request);
                        // the managed list owns everything else.
                        s.extend(
                            self.work[reply.device]
                                .sessions
                                .drain(..)
                                .filter(is_discovered_external),
                        );
                        self.work[reply.device].sessions = s;
                        self.inherit_pins(reply.device);
                        self.follow_listed(reply.device);
                        let recovered = self.work[reply.device].error.take().is_some();
                        self.work[reply.device].fetched = transport::now();
                        self.sync_device_pins(reply.device);
                        // Back after an outage (its capabilities check failed with it): ask
                        // now, so its outside terminals and vitals follow at once.
                        if recovered && !self.providers.contains_key(&reply.device) {
                            self.check_providers(reply.device);
                        }
                        self.session_list.record(
                            &self.devices[reply.device],
                            &self.work[reply.device].sessions,
                            self.work[reply.device].fetched,
                        );
                        if self.work[reply.device]
                            .sessions
                            .iter()
                            .any(|s| s.container.is_some())
                            && !self.containers.contains_key(&reply.device)
                            && !self.container_errors.contains_key(&reply.device)
                            && !self.containers_loading.contains(&reply.device)
                            && self.send(reply.device, Operation::Containers)
                        {
                            self.containers_loading.insert(reply.device);
                        }
                        if let Some((device, id)) = selected_identity {
                            if let Some(index) = self
                                .session_rows()
                                .iter()
                                .position(|(d, s)| *d == device && workspaces::runtime_key(s) == id)
                            {
                                self.selected = index;
                            } else if self
                                .returned
                                .as_ref()
                                .is_some_and(|(d, k, _)| *d == reply.device && *k == id)
                            {
                                // Just returned from it: an `exit` or a quit agent ended it.
                                // (A reply already in flight at the return may still list
                                // it; the mark stays until a listing lacks it, or the next
                                // attach.)
                                let (_, _, label) = self.returned.take().unwrap();
                                self.last_session = None;
                                self.selected = self.session_rows().len();
                                self.set_notice(format!("{label} ended"));
                            } else {
                                self.selected = self.session_rows().len();
                                self.set_notice(
                                    "Selected terminal no longer observed · choose another session"
                                        .into(),
                                );
                            }
                        }
                    }
                    Err(_) => {
                        self.work[reply.device].error = Some("Invalid session metadata".into());
                    }
                }
                let identity = self
                    .selected_session()
                    .map(|(d, s)| (d, workspaces::runtime_key(&s)));
                self.reconcile_session_selection(identity);
                self.reconcile_picker(reply.device);
                if self
                    .attach_check
                    .as_ref()
                    .is_some_and(|(d, _, _, generation)| {
                        *d == reply.device && *generation == reply.generation
                    })
                {
                    let (d, expected, watch, _) = self.attach_check.take().unwrap();
                    if self.work[d].error.is_none() {
                        if let Some(current) = self.work[d]
                            .sessions
                            .iter()
                            .find(|s| {
                                workspaces::runtime_key(s) == workspaces::runtime_key(&expected)
                            })
                            .cloned()
                        {
                            self.pending_attach = Some((d, current, watch));
                        } else {
                            self.set_notice_as(
                                NoticeKind::Warning,
                                "Selected terminal ended or changed · no attachment started".into(),
                            );
                        }
                    }
                }
            }
            Operation::RecentFolders => {
                let dirs: Vec<String> = serde_json::from_value(value).unwrap_or_default();
                let asked = self
                    .recent_folders
                    .get(&reply.device)
                    .map_or_else(transport::now, |(_, at)| *at);
                let dirs = dirs.into_iter().take(200).collect();
                self.recent_folders.insert(reply.device, (dirs, asked));
            }
            Operation::AgentHistory { provider, .. } => {
                if let Some(agent) = crate::model::agent(&provider) {
                    let dates: BTreeMap<String, u64> =
                        serde_json::from_value(value).unwrap_or_default();
                    let key = (reply.device, agent.id);
                    let asked = self
                        .agent_history
                        .get(&key)
                        .map_or_else(transport::now, |(_, at)| *at);
                    self.agent_history.insert(key, (dates, asked));
                }
            }
            Operation::ExternalSessions => {
                if let Ok(mut external) = serde_json::from_value::<Vec<Session>>(value) {
                    external.retain(|n| !self.is_stopping(reply.device, n));
                    let selected = self
                        .selected_session()
                        .map(|(d, s)| (d, workspaces::runtime_key(&s)));
                    let rows = &mut self.work[reply.device].sessions;
                    rows.retain(|s| !is_discovered_external(s));
                    rows.append(&mut external);
                    self.reconcile_session_selection(selected);
                }
            }
            Operation::AdoptSession { id, .. } => {
                let window = value["window"]
                    .as_str()
                    .and_then(crate::adoption::window_note);
                match serde_json::from_value::<Session>(value) {
                    Ok(s) => {
                        self.externals_changed(reply.device);
                        self.work[reply.device].sessions.retain(|row| row.id != *id);
                        self.work[reply.device].sessions.push(s.clone());
                        let agent = s.provider != "shell";
                        self.open_session(reply.device, s, false);
                        // (After the attach check, whose own "Checking…" it replaces.)
                        // A moved agent runs in its old terminal's shell: quitting it
                        // leaves that shell (`exit` there ends the session).
                        let shell = agent.then_some(" · quitting the agent returns to its shell");
                        if window.is_some() || shell.is_some() {
                            self.set_notice(format!(
                                "Moved into cx{}{}",
                                window.map(|n| format!(" · {n}")).unwrap_or_default(),
                                shell.unwrap_or_default()
                            ));
                        }
                    }
                    Err(_) => self.set_notice_as(
                        NoticeKind::Error,
                        "Move response invalid · refresh before retrying".into(),
                    ),
                }
            }
            Operation::Create(_)
            | Operation::CreateYolo(_)
            | Operation::ContainerCreate { .. }
            | Operation::ContainerAgentCreate { .. } => {
                match serde_json::from_value::<Session>(value) {
                    Ok(s) => {
                        let key = workspaces::runtime_key(&s);
                        let sessions = &mut self.work[reply.device].sessions;
                        let listed = sessions.iter().any(|c| workspaces::runtime_key(c) == key);
                        sessions.retain(|current| workspaces::runtime_key(current) != key);
                        sessions.push(s.clone());
                        // A resume of a conversation already open in cx: the device sent
                        // that session (never a second copy), so this attaches it.
                        if listed {
                            self.set_notice(format!(
                                "Already open → {}",
                                session_preview::label(&s)
                            ));
                        }
                        self.pending_attach = Some((reply.device, s, false));
                    }
                    Err(_) => self.set_notice_as(
                        NoticeKind::Error,
                        "Creation response invalid · refresh before retrying".into(),
                    ),
                }
            }
            Operation::CommandPanel { .. } => {
                if let (Some(id), Some(cols), Some(rows)) = (
                    value["id"].as_str(),
                    value["cols"].as_u64(),
                    value["rows"].as_u64(),
                ) {
                    self.command_panel = Some(CommandPanel {
                        device: reply.device,
                        id: id.to_string(),
                        cols: cols as u16,
                        rows: rows as u16,
                        lines: vec![],
                        alive: true,
                        status: None,
                        inflight: false,
                        last_poll: std::time::Instant::now()
                            - std::time::Duration::from_millis(500),
                        label: self.command_panel_label.take().unwrap_or_default(),
                        quiet: std::mem::take(&mut self.yz.shell_quiet),
                    });
                } else {
                    self.set_notice_as(
                        NoticeKind::Error,
                        "Command could not start · refresh before retrying".into(),
                    );
                }
            }
            Operation::CapturePane { id, .. } => {
                let mut finished = None;
                if let Some(panel) = self.command_panel.as_mut().filter(|p| p.id == *id) {
                    panel.inflight = false;
                    panel.last_poll = std::time::Instant::now();
                    // tmux clears the pane and shows "Pane is dead" on exit, so
                    // drop that marker and keep the last frame that had output
                    // rather than overwriting it with the emptied screen.
                    let fresh: Vec<String> = value["lines"]
                        .as_array()
                        .map(|lines| {
                            lines
                                .iter()
                                .filter_map(|l| l.as_str())
                                .filter(|l| !l.trim_start().starts_with("Pane is dead (status"))
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default();
                    let meaningful = fresh.iter().any(|l| !l.trim().is_empty());
                    if meaningful || panel.lines.iter().all(|l| l.trim().is_empty()) {
                        panel.lines = fresh;
                    }
                    let was_alive = panel.alive;
                    panel.alive = value["alive"].as_bool().unwrap_or(false);
                    panel.status = value["status"].as_i64().map(|s| s as i32);
                    if was_alive && !panel.alive {
                        let empty = panel.lines.iter().all(|l| l.trim().is_empty());
                        // `;` (quiet): a success leaves nothing to read either.
                        let empty = empty || (panel.quiet && panel.status == Some(0));
                        finished = Some((panel.status, empty, panel.id.clone(), panel.device));
                    }
                }
                if let Some((status, empty, id, device)) = finished {
                    self.set_notice(match status {
                        Some(0) | None => "Command finished".into(),
                        Some(code) => format!("Command exited with status {code}"),
                    });
                    // Nothing to read: close the panel rather than show an empty box.
                    if empty {
                        self.command_panel = None;
                        self.send(device, Operation::PaneClose { id });
                    }
                }
            }
            Operation::PaneInput { .. } | Operation::PaneClose { .. } => {}
            Operation::PinSet { ref session, .. } => {
                self.pin_answered(reply.device, session, Ok(value["pinned_at"].as_u64()));
            }
            Operation::RenameSession { .. } => {
                let name = value["name"].as_str().unwrap_or("");
                self.set_notice(if value["named"].as_bool() == Some(true) {
                    format!("Renamed {}", safe_text(name))
                } else {
                    "Name given back to its agent".into()
                });
                self.work[reply.device].loading = self.send(reply.device, Operation::Sessions);
            }
            Operation::StopSession { .. }
            | Operation::StopAgentSession { .. }
            | Operation::StopExternal { .. } => {
                self.stop_answered(reply.device, &reply.op, false);
                // A split session went whole: say how many panes.
                let panes = value["panes"]
                    .as_u64()
                    .filter(|n| *n > 1)
                    .map(|n| format!(" · {n} panes"))
                    .unwrap_or_default();
                self.set_notice(format!(
                    "Session stopped{panes} · {}",
                    identity(&self.devices[reply.device])
                ));
                if matches!(reply.op, Operation::StopExternal { .. }) {
                    self.externals_changed(reply.device);
                }
                self.work[reply.device].loading = self.send(reply.device, Operation::Sessions);
            }
            _ => {}
        }
    }
}

/// A capability string as helpers spell them: lowercase words joined by `-`, ending in
/// a version (`volumes-v1`), at most 64 characters.
fn capability_name(s: &str) -> bool {
    s.len() <= 64
        && s.rsplit_once("-v").is_some_and(|(name, v)| {
            !name.is_empty()
                && !v.is_empty()
                && v.bytes().all(|b| b.is_ascii_digit())
                && name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}
