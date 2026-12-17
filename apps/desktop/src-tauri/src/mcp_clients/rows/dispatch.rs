use super::*;
use datastratum_mcp_bridge::RowTool;

pub(in crate::mcp_clients) async fn invoke<R: Runtime>(
    app: &AppHandle<R>,
    session: &str,
    request: RowTool,
    send: &mut (dyn for<'a> FnMut(&'a str) -> bool + Send),
) -> Result<()> {
    let clients = app.state::<McpClients>();
    let read = matches!(request, RowTool::Read { .. });
    let pending = clients.access(|r, _| {
        let epoch = r.activity_epoch(session)?;
        let owner = r.sessions.get(session).ok_or(UNPAIRED)?;
        let grant = match &request {
            RowTool::Discover => {
                let Some(g) = r.rows.get(session).and_then(|s| s.grant.as_ref()) else {
                    return if send(r#"{"grants":[]}"#) {
                        Ok(None)
                    } else {
                        Err(CHANGED.into())
                    };
                };
                g
            }
            RowTool::Read { grant } => match r.row_grant(session, grant) {
                Ok(g) => {
                    // The SDK may have handed an earlier response to its writer while the client
                    // sends another call. Bound callbacks even for an unresponsive output pipe.
                    if r.row_stdout
                        .get(session)
                        .is_some_and(|receipts| receipts.len() >= 16)
                    {
                        r.store
                            .event(owner, "Row request withheld pending STDIO receipts", 0)?;
                        return Err(
                            "Previous row handoffs are awaiting their STDIO receipts.".into()
                        );
                    }
                    g
                }
                Err(e) => {
                    r.store.event(owner, "Row request denied", 0)?;
                    return Err(e);
                }
            },
        };
        Ok(Some((grant.id.clone(), grant.review.clone(), epoch)))
    })?;
    let Some((id, review, epoch)) = pending else {
        return Ok(());
    };
    #[cfg(all(test, feature = "fixtures", target_os = "macos"))]
    if read {
        clients.pause_row_fixture().await
    }
    // All result bytes are from the human's approved preview. A new independent
    // read checks both the page and its native identity immediately before release.
    let checked = async {
        recheck(app, &review).await?;
        review.scope.source.with_authority(
            &app.state::<crate::workspaces::Workspaces>().for_session(review.scope.source.session_id()).await.workbench, &app.state::<Profiles>(), || {
                clients.access(|r, _| {
                    r.check_activity(session, epoch)?;
                    let grant = r.row_grant(session, &id)?;
                    if !read {
                        let discovery = serde_json::json!({"grants":[{"grant":id,"operations":["execute_read_query"]}]}).to_string();
                        return if send(&discovery) { Ok(()) } else { Err(CHANGED.into()) };
                    }
                    let deadline = grant.deadline.clone();
                    let mut audit = grant.audit.clone();
                    audit.scope.operation = Some(new_id());
                    let receipt = grant.view("uncertain");
                    // Commit the conservative receipt before the first byte can leave.
                    // A power loss, partial frame, EOF or failed STDIO flush never reopens this grant.
                    r.store.row(&audit, "Row handoff unconfirmed; grant consumed")?;
                    if clients.clock.remaining(&deadline, clients.clock.now()?) == 0 {
                        r.end_row(session, &id, "expired", "Row grant expired before dispatch")?;
                        return Err(CHANGED.into());
                    }
                    let slot = r.rows.get_mut(session).ok_or(CHANGED)?;
                    slot.grant = None;
                    slot.receipt = Some(receipt);
                    if send(&review.page.result_json) {
                        r.row_stdout.entry(session.to_owned()).or_default().insert(id.clone(), audit);
                        Ok(())
                    } else {
                        Err(CHANGED.into())
                    }
                })
            }
        ).await
    }.await;
    if checked.is_err() {
        let _ = clients.access(|r, _| {
            if r.check_activity(session, epoch).is_ok() && r.row_grant(session, &id).is_ok() {
                r.end_row(
                    session,
                    &id,
                    "changed",
                    "Row page withheld after source check",
                )?;
            }
            Ok(())
        });
    }
    checked
}
