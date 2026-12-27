#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
#![recursion_limit = "256"]

mod activity;
mod ai_context;
#[cfg(all(test, feature = "fixtures"))]
mod ai_context_integration;
#[cfg(all(test, feature = "fixtures"))]
mod ai_index_integration;
mod ai_providers;
mod application_menu;
mod assistant_trust;
mod background_jobs;
mod backup_commands;
#[cfg(test)]
mod command_acl_tests;
mod data_movement;
mod database_discovery;
mod draft_commands;
#[cfg(test)]
mod duckdb_editor_ipc_tests;
#[cfg(test)]
mod duckdb_source_ipc_tests;
mod editor_commands;
mod exit_wait;
mod export_commands;
mod export_picker;
mod export_worker;
mod history_commands;
mod import_commands;
mod import_file;
mod index_proposals;
mod key_browser;
#[cfg(test)]
mod key_edit_ipc_tests;
#[cfg(test)]
mod key_hash_ipc_tests;
#[cfg(test)]
mod key_ipc_tests;
#[cfg(test)]
mod key_test_window;
#[cfg(all(test, feature = "fixtures", target_os = "macos"))]
mod mcp_change_integration;
mod mcp_change_source;
mod mcp_clients;
#[cfg(all(test, feature = "fixtures", target_os = "macos"))]
mod mcp_comparison_integration;
#[cfg(all(test, feature = "fixtures", target_os = "macos"))]
mod mcp_integration;
#[cfg(all(test, feature = "fixtures", target_os = "macos"))]
mod mcp_query_integration;
#[cfg(all(test, feature = "fixtures", target_os = "macos"))]
mod mcp_reconnect_integration;
#[cfg(all(test, feature = "fixtures", target_os = "macos"))]
mod mcp_row_integration;
mod mcp_row_source;
#[cfg(all(test, feature = "fixtures", target_os = "macos"))]
mod mcp_sql_integration;
#[cfg(test)]
mod mongo_aggregation_ipc_tests;
mod mongo_browser;
#[cfg(test)]
mod mongo_edit_ipc_tests;
#[cfg(test)]
mod mongo_ipc_tests;
#[cfg(test)]
mod mongo_profile_race_tests;
#[cfg(test)]
mod mysql_catalog_ipc_tests;
#[cfg(test)]
mod mysql_profile_tests;
#[cfg(test)]
mod mysql_sql_ipc_tests;
#[cfg(test)]
mod mysql_table_exit_tests;
#[cfg(test)]
mod mysql_table_ipc_tests;
use datastratum_desktop_native::native_entry;
mod plugins;
#[cfg(all(test, feature = "fixtures"))]
mod portable_integration;
mod portable_picker;
mod portable_profile;
mod portable_workspace;
mod private_fixture;
#[cfg(all(test, feature = "fixtures"))]
mod private_fixture_integration;
mod private_state;
mod profile_commands;
#[cfg(test)]
mod profile_fixture;
mod profile_network;
mod profiles;
mod query_export;
mod running_work;
mod schedules;
#[cfg(test)]
mod server_explorer_ipc_tests;
#[cfg(all(test, feature = "fixtures"))]
mod silent_proxy;
mod smoke;
#[cfg(test)]
mod sqlite_catalog_ipc_tests;
#[cfg(test)]
mod sqlite_editor_ipc_tests;
#[cfg(test)]
mod sqlite_file_ipc_tests;
#[cfg(test)]
mod sqlite_table_ipc_tests;
mod sqlserver;
mod table_commands;
mod transfer_commands;
use datastratum_desktop_native::tunnel;
mod usage_statistics;
mod user_guide;
mod workbench;
mod workbench_windows;
mod workspaces;

use datastratum_application::connection::ConnectionMode;
use datastratum_core::{MetadataPage, WorkbenchContext};
use mongo_browser::MongoBrowser;
use std::ffi::OsString;
use tauri::Manager;
use workbench::Workbench;
use workspaces::{Scoped, Workspaces};

const SMOKE_READY_EXIT_CODE: i32 = 42;

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn ds_install_editor_history(webview: *mut std::ffi::c_void);
}

struct LaunchMode {
    smoke_test: bool,
    connected_smoke: bool,
}

#[tauri::command]
async fn shell_ready(
    app: tauri::AppHandle,
    mode: tauri::State<'_, LaunchMode>,
    workspaces: tauri::State<'_, Workspaces>,
    session_id: Option<String>,
    first_object: Option<String>,
) -> Result<(), ()> {
    if !mode.smoke_test {
        return Ok(());
    }
    smoke::milestone("shell_ready received");
    let session = session_id.as_deref().unwrap_or_default();
    let object = first_object.as_deref().unwrap_or_default();
    let ready = if !mode.connected_smoke {
        true
    } else {
        workspaces.confirms_rendered_object(session, object).await
    };
    if ready {
        smoke::milestone("shell_ready accepted; exit requested");
        app.exit(SMOKE_READY_EXIT_CODE);
    } else {
        smoke::milestone("shell_ready refused: the rendered object was not confirmed");
    }
    Ok(())
}

#[tauri::command]
async fn workbench_context(
    workbench: Scoped<Workbench>,
    mongo: Scoped<MongoBrowser>,
    retry: Option<bool>,
) -> Result<WorkbenchContext, serde_json::Value> {
    let _route = mongo.route.lock().await;
    if let Some(context) = workbench
        .keys
        .context(retry.unwrap_or(false))
        .await
        .map_err(|message| match workbench.keys.launch_engine() {
            Some(engine) => serde_json::json!({"engine":engine,"message":message}),
            None => serde_json::Value::String(message),
        })?
    {
        return Ok(context);
    }
    if let Some(context) = mongo
        .context(retry.unwrap_or(false))
        .await
        .map_err(|message| serde_json::json!({ "engine": "mongodb", "message": message }))?
    {
        return Ok(context);
    }
    workbench
        .context(retry.unwrap_or(false))
        .await
        .map_err(serde_json::Value::String)
}

#[tauri::command]
async fn schema_columns(
    workbench: Scoped<Workbench>,
    session_id: String,
    schema: String,
    table: String,
) -> Result<datastratum_core::MetadataColumns, String> {
    workbench.columns(&session_id, &schema, &table).await
}

#[tauri::command]
async fn schema_objects(
    workbench: Scoped<Workbench>,
    mode: tauri::State<'_, LaunchMode>,
    session_id: String,
    schema: String,
    after: Option<String>,
    limit: u16,
    search: Option<String>,
) -> Result<MetadataPage, String> {
    let Some(search) = search.filter(|needle| !needle.is_empty()) else {
        return workbench
            .objects(
                &session_id,
                &schema,
                after.as_deref(),
                limit,
                mode.connected_smoke,
            )
            .await;
    };
    workbench
        .objects_matching(
            &session_id,
            &schema,
            after.as_deref(),
            limit,
            mode.connected_smoke,
            &search,
        )
        .await
}

fn desktop_context<R: tauri::Runtime>() -> tauri::Context<R> {
    tauri::generate_context!()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LauncherEngine {
    Postgres,
    SqlServer,
    Mongo,
    Keys(datastratum_keyvalue::KeyEngine),
}

fn launcher_engine(
    args: &[OsString],
    has_connection: bool,
) -> Result<LauncherEngine, &'static str> {
    let mut selected = None;
    let mut args = args.iter();
    while let Some(argument) = args.next() {
        let engine = if argument == "--engine" {
            Some(
                args.next()
                    .and_then(|arg| arg.to_str())
                    .ok_or("--engine requires postgresql, sqlserver, mongodb, redis or valkey.")?,
            )
        } else {
            argument
                .to_str()
                .and_then(|arg| arg.strip_prefix("--engine="))
        };
        if let Some(engine) = engine {
            if selected.is_some() || !has_connection {
                return Err("Select the engine once, with an explicit environment connection.");
            }
            selected = Some(match engine {
                "postgresql" => LauncherEngine::Postgres,
                "sqlserver" => LauncherEngine::SqlServer,
                "mongodb" => LauncherEngine::Mongo,
                "redis" => LauncherEngine::Keys(datastratum_keyvalue::KeyEngine::Redis),
                "valkey" => LauncherEngine::Keys(datastratum_keyvalue::KeyEngine::Valkey),
                _ => {
                    return Err(
                        "--engine requires postgresql, sqlserver, mongodb, redis or valkey.",
                    );
                }
            });
        }
    }
    Ok(selected.unwrap_or(LauncherEngine::Postgres))
}

fn main() {
    if workbench::duckdb_writer::mode() {
        if workbench::duckdb_writer::main().is_err() {
            std::process::exit(1);
        }
        return;
    }
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    #[cfg(windows)]
    if let Some(code) = user_guide::helper_exit_code(&args) {
        std::process::exit(code);
    }
    let has = |flag: &str| args.iter().any(|arg| arg == flag);
    let smoke_test = has("--smoke-test");
    let connection = if has("--fixture") {
        #[cfg(feature = "fixtures")]
        {
            Some(ConnectionMode::LoopbackFixture)
        }
        #[cfg(not(feature = "fixtures"))]
        {
            eprintln!("--fixture requires a development build with the fixtures feature.");
            std::process::exit(2)
        }
    } else if has("--connect-env") {
        Some(ConnectionMode::VerifiedTls)
    } else {
        None
    };
    let engine = launcher_engine(&args, connection.is_some()).unwrap_or_else(|message| {
        eprintln!("{message}");
        std::process::exit(2);
    });
    if engine == LauncherEngine::SqlServer && !has("--connect-env") {
        eprintln!("SQL Server requires an explicit --connect-env launch.");
        std::process::exit(2);
    }
    let mut context = desktop_context();
    if smoke_test {
        smoke::enable();
        smoke::milestone("launch started");
        for window in &mut context.config_mut().app.windows {
            window.visible = false;
            window.incognito = true;
        }
    }

    let builder = tauri::Builder::default();
    // A smoke launch on macOS never takes the place of the person's active application.
    // Its window is then never key and may be covered, and macOS may throttle the timers
    // of such a window's page: timing-dependent behaviour can differ from a normal launch,
    // which a smoke launch does not exercise.
    #[cfg(target_os = "macos")]
    let builder = builder.activate_ignoring_other_apps(!smoke_test);
    builder
        .manage(LaunchMode {
            smoke_test,
            connected_smoke: smoke_test && connection.is_some(),
        })
        // Before the main window is built in `setup`, so that its first page load always
        // finds the page numbers (`page_loaded`); it depends on nothing.
        .manage(workbench_windows::WorkbenchWindows::default())
        .setup(move |app| {
            smoke::milestone("setup started");
            // The main window is built here rather than from the configuration, so it gets the
            // same navigation and new-window guards as workbench windows.
            let main = app
                .config()
                .app
                .windows
                .iter()
                .find(|w| w.label == "main")
                .cloned()
                .ok_or("The main window configuration is missing.")?;
            workbench_windows::guarded(
                app.handle(),
                tauri::WebviewWindowBuilder::from_config(app.handle(), &main)?,
            )
            .build()?;
            smoke::milestone("window built");
            application_menu::install(app)?;
            let directory = std::env::var_os("DATASTRATUM_STATE_DIR")
                .map(std::path::PathBuf::from)
                .map_or_else(|| app.path().app_local_data_dir(), Ok)?;
            #[cfg(feature = "fixtures")]
            let directory = if matches!(connection, Some(ConnectionMode::LoopbackFixture)) {
                std::env::var_os("DATASTRATUM_FIXTURE_STATE_DIR")
                    .map(std::path::PathBuf::from)
                    .unwrap_or(directory)
            } else {
                directory
            };
            workbench::duckdb_sources::configure_resources(&directory);
            {
                // Sends nothing until the person decides, and never without a release key.
                let usage = usage_statistics::install(&directory, smoke_test);
                tauri::async_runtime::spawn(usage.run());
            }
            app.manage(portable_workspace::PortableWorkspace::new(
                directory.clone(),
            ));
            app.manage(sqlserver::SqlServer::with_result_directory(
                matches!(engine, LauncherEngine::SqlServer),
                directory.clone(),
            ));
            app.manage(schedules::Schedules::new(directory.clone()));
            app.manage(plugins::Plugins::new(directory.clone()));
            app.manage(profiles::Profiles::new(directory.clone()));
            app.manage(export_commands::Exports::open(&directory));
            app.manage(import_commands::Imports::open(&directory));
            app.manage(workbench::snapshots::Snapshots::open(&directory));
            app.manage(workbench::live_diagram::schema::Reviews::default());
            app.manage(mcp_clients::McpClients::new(directory.clone()));
            app.manage(assistant_trust::AssistantTrust::new(directory.clone()));
            app.manage(index_proposals::IndexProposals::new(directory.clone()));
            app.manage(ai_context::AiContexts::new(directory.clone()));
            app.manage(ai_providers::install(directory.clone()));
            app.manage(private_fixture::PrivateFixtures::new(directory.clone()));
            app.manage(backup_commands::Backups::open(&directory));
            app.manage(transfer_commands::comparison::Comparisons::default());
            app.manage(transfer_commands::Transfers::open(&directory));
            app.manage(data_movement::DataMovement::open(&directory));
            let target = connection.map(|mode| (mode, directory));
            let shared = workspaces::Shared::default();
            let first = match engine {
                LauncherEngine::SqlServer => workspaces::launch_pair(&shared, None, None),
                LauncherEngine::Mongo => workspaces::launch_pair(&shared, None, target),
                LauncherEngine::Postgres => workspaces::launch_pair(&shared, target, None),
                LauncherEngine::Keys(engine) => {
                    let (mut workbench, mongo) = workspaces::launch_pair(&shared, None, None);
                    if let Some((mode, directory)) = target {
                        workbench.keys = key_browser::KeyBrowser::new(engine, mode, directory);
                    }
                    (workbench, mongo)
                }
            };
            // A launcher connection opens in the first workspace. Saved profiles and local
            // files can open further workspaces in the same window.
            app.manage(Workspaces::new(shared, first));
            schedules::start(app.handle().clone());
            mcp_clients::start_mcp_host(app.handle().clone());
            {
                // Starts the assistant endpoint only if the operator left it on.
                let app = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    let trust = app.state::<assistant_trust::AssistantTrust>();
                    trust.link(mcp_clients::trusted_links(app.clone()));
                    trust.launch().await;
                });
            }
            Ok(())
        })
        .on_page_load(|webview, payload| {
            // Started comes once the new document has replaced the old one.
            if payload.event() == tauri::webview::PageLoadEvent::Started {
                smoke::milestone("page load started");
                workbench_windows::page_loaded(webview.app_handle(), webview.label());
            } else {
                smoke::milestone("page load finished");
            }
        })
        .on_window_event(|window, event| {
            if matches!(event, tauri::WindowEvent::Destroyed) {
                workbench_windows::window_destroyed(window.app_handle(), window.label());
            }
        })
        .invoke_handler(workbench_windows::authorize(tauri::generate_handler![
            shell_ready,
            user_guide::open_user_guide,
            workbench_context,
            workspaces::workspaces_list,
            workspaces::workspace_open,
            workspaces::workspace_close,
            profile_commands::workspace_open_database,
            database_discovery::connection_databases,
            database_discovery::connection_collections,
            database_discovery::connection_schemas,
            workbench_windows::workbench_window_open,
            workbench_windows::workbench_window_start,
            workbench_windows::page::workbench_page,
            workbench_windows::workbench_window_close,
            workbench_windows::changes::workbench_window_changes,
            workbench_windows::changes::workbench_window_decide,
            workbench_windows::changes::workbench_window_acknowledge,
            workbench::snapshots::snapshot_schemas,
            workbench::snapshots::snapshot_start,
            workbench::snapshots::snapshot_status,
            workbench::snapshots::snapshot_cancel,
            workbench::snapshots::snapshot_list,
            workbench::snapshots::snapshot_tables,
            workbench::snapshots::snapshot_definitions,
            workbench::snapshots::designer::pg_designer_open,
            workbench::snapshots::designer::pg_designer_preview,
            workbench::snapshots::designer::pg_designer_review,
            workbench::snapshots::designer::execution::pg_designer_apply,
            workbench::snapshots::designer::execution::pg_designer_status,
            workbench::snapshots::designer::execution::pg_designer_verify,
            workbench::administration::pg_admin_observe,
            workbench::snapshots::physical_er::snapshot_er_page,
            workbench::live_diagram::live_diagram_read,
            workbench::live_diagram::schema::live_diagram_schema_review,
            workbench::live_diagram::schema::live_diagram_schema_apply,
            workbench::live_diagram::schema::live_diagram_schema_verify,
            workbench::live_diagram::schema::live_diagram_schema_pending,
            sqlserver::sqlserver_live_diagram,
            sqlserver::sqlserver_diagram_schema_review,
            sqlserver::sqlserver_diagram_schema_apply,
            sqlserver::sqlserver_diagram_schema_verify,
            sqlserver::sqlserver_diagram_schema_pending,
            workbench::snapshots::physical_er::snapshot_er_detail,
            workbench::snapshots::physical_er::snapshot_er_columns,
            workbench::snapshots::comparison::snapshot_compare_page,
            workbench::snapshots::comparison::snapshot_compare_detail,
            workbench::snapshots::comparison::migration::migration_plan_page,
            workbench::snapshots::comparison::migration::migration_plan_sql,
            backup_commands::backup_open,
            backup_commands::backup_choose,
            backup_commands::backup_start,
            backup_commands::backup_prepare,
            backup_commands::backup_restore,
            backup_commands::backup_status,
            backup_commands::backup_stop,
            backup_commands::backup_verify,
            backup_commands::backup_verify_through,
            mcp_clients::mcp_clients_state,
            mcp_clients::mcp_inbox,
            mcp_clients::mcp_client_pause,
            mcp_clients::preferences::mcp_preferences_save,
            mcp_clients::preferences::mcp_preferences_list,
            mcp_clients::preferences::mcp_preferences_remove,
            mcp_clients::mcp_setup_preview,
            mcp_clients::mcp_setup_apply,
            mcp_clients::mcp_access_inspect,
            mcp_clients::mcp_access_objects,
            mcp_clients::mcp_access_review,
            mcp_clients::mcp_access_grant,
            mcp_clients::mcp_access_revoke,
            mcp_clients::mcp_access_duration,
            mcp_clients::mcp_access_forget,
            mcp_clients::mcp_access_restore,
            assistant_trust::mcp_assistants_state,
            assistant_trust::mcp_assistants_endpoint_set,
            assistant_trust::mcp_assistants_login_approve,
            assistant_trust::mcp_assistants_login_deny,
            assistant_trust::mcp_assistants_revoke_trust,
            assistant_trust::mcp_assistants_end_session,
            mcp_clients::mcp_access_set_inspect,
            mcp_clients::mcp_access_set_review,
            mcp_clients::mcp_access_set_grant,
            mcp_clients::mcp_access_set_refresh,
            mcp_clients::mcp_access_set_revoke,
            mcp_clients::mcp_access_set_duration,
            mcp_clients::mcp_request_review,
            mcp_clients::mcp_request_decide,
            mcp_clients::mcp_request_auto,
            mcp_clients::mcp_request_handoff,
            mcp_clients::mcp_clients_review,
            mcp_clients::mcp_clients_confirm,
            mcp_clients::mcp_clients_reject,
            mcp_clients::mcp_clients_dismiss,
            mcp_clients::mcp_clients_decline,
            mcp_clients::mcp_clients_scope,
            mcp_clients::mcp_clients_grant,
            mcp_clients::mcp_clients_revoke,
            mcp_clients::mcp_comparison_captures,
            mcp_clients::mcp_comparison_review,
            mcp_clients::mcp_comparison_grant,
            mcp_clients::mcp_comparison_revoke,
            mcp_clients::mcp_comparison_take,
            mcp_clients::mcp_comparison_opened,
            mcp_clients::mcp_row_scope,
            mcp_clients::mcp_row_review,
            mcp_clients::mcp_row_grant,
            mcp_clients::mcp_row_revoke,
            mcp_clients::mcp_query_scope,
            mcp_clients::mcp_query_review,
            mcp_clients::mcp_query_grant,
            mcp_clients::mcp_query_revoke,
            mcp_clients::mcp_query_take,
            mcp_clients::mcp_query_opened,
            mcp_clients::mcp_sql_state,
            mcp_clients::mcp_sql_inspect,
            mcp_clients::mcp_sql_grant,
            mcp_clients::mcp_sql_revoke,
            mcp_clients::mcp_sql_duration,
            mcp_clients::mcp_sql_release,
            mcp_clients::mcp_sql_decline,
            mcp_clients::mcp_sql_resume,
            mcp_clients::mcp_sql_production,
            portable_picker::portable_choose,
            schedules::commands::schedule_run_review,
            schedules::commands::schedule_history_jobs,
            schedules::commands::schedule_view,
            schedules::commands::schedule_choose_output,
            schedules::commands::schedule_enable,
            schedules::commands::schedule_disable,
            schedules::commands::schedule_cancel,
            schedules::commands::schedule_verify,
            schedules::commands::schedule_closing,
            schedules::commands::schedule_shutdown,
            schedules::commands::schedule_close_pending,
            usage_statistics::usage_statistics_state,
            usage_statistics::usage_statistics_decide,
            usage_statistics::usage_statistics_sent,
            usage_statistics::usage_statistics_catalog,
            usage_statistics::usage_statistics_reset,
            plugins::plugin_choose,
            plugins::plugin_install,
            plugins::plugin_list,
            plugins::plugin_enable,
            plugins::plugin_remove,
            plugins::plugin_destination,
            plugins::plugin_start,
            plugins::plugin_status,
            plugins::plugin_cancel,
            sqlserver::sqlserver_format,
            mcp_clients::catalog::mcp_catalog_scope,
            mcp_clients::catalog::mcp_catalog_review,
            mcp_clients::catalog::mcp_catalog_grant,
            mcp_clients::catalog::mcp_catalog_status,
            mcp_clients::catalog::mcp_catalog_revoke,
            sqlserver::sqlserver_launcher,
            sqlserver::sqlserver_open,
            sqlserver::sqlserver_objects,
            sqlserver::sqlserver_columns,
            sqlserver::sqlserver_execute,
            sqlserver::sqlserver_execution,
            sqlserver::sqlserver_page,
            sqlserver::sqlserver_cancel,
            sqlserver::sqlserver_close,
            sqlserver::grid::sqlserver_grid_open,
            sqlserver::grid::sqlserver_grid_page,
            sqlserver::grid::sqlserver_grid_count,
            sqlserver::grid::sqlserver_grid_cancel_count,
            sqlserver::grid::sqlserver_grid_review,
            sqlserver::grid::sqlserver_grid_apply,
            sqlserver::grid::sqlserver_grid_receipt,
            sqlserver::grid::sqlserver_grid_verify,
            sqlserver::grid::sqlserver_grid_close,
            portable_workspace::portable_state,
            portable_workspace::portable_trust,
            portable_workspace::portable_forget,
            portable_workspace::portable_map,
            portable_profile::portable_profiles,
            portable_workspace::portable_connect,
            portable_workspace::draft::portable_draft,
            portable_workspace::draft::portable_opened,
            portable_workspace::draft::portable_release,
            mcp_clients::mcp_change_scope,
            mcp_clients::mcp_change_grant,
            mcp_clients::mcp_change_revoke,
            mcp_clients::mcp_change_decide,
            mcp_clients::mcp_change_verify,
            mcp_clients::mcp_change_archive,
            index_proposals::index_proposal_list,
            index_proposals::index_proposal_status,
            index_proposals::index_proposal_approve,
            index_proposals::index_proposal_decline,
            index_proposals::index_proposal_verify,
            ai_context::ai_context_open,
            ai_context::ai_context_review,
            ai_context::ai_context_send,
            ai_context::ai_context_allow,
            ai_context::ai_context_followup,
            ai_context::ai_context_tables,
            ai_context::ai_context_stop,
            ai_context::ai_context_status,
            ai_context::ai_context_release,
            ai_providers::ai_providers_list,
            ai_providers::ai_provider_save,
            ai_providers::ai_provider_remove,
            ai_providers::ai_provider_key,
            ai_providers::ai_provider_key_remove,
            ai_providers::ai_provider_models,
            ai_providers::ai_provider_codex_choose,
            ai_providers::ai_providers_local_only,
            private_fixture::private_fixture_open,
            private_fixture::private_fixture_key,
            private_fixture::private_fixture_keys,
            private_fixture::private_fixture_history,
            private_fixture::private_fixture_choose,
            private_fixture::private_fixture_preview,
            private_fixture::private_fixture_discard,
            private_fixture::private_fixture_create,
            private_fixture::private_fixture_status,
            private_fixture::private_fixture_cancel,
            private_fixture::private_fixture_verify,
            private_fixture::private_fixture_release,
            transfer_commands::comparison::customer_compare_open,
            transfer_commands::comparison::customer_compare_start,
            transfer_commands::comparison::customer_compare_status,
            transfer_commands::comparison::customer_compare_cancel,
            transfer_commands::comparison::customer_compare_close,
            transfer_commands::transfer_open,
            transfer_commands::transfer_tables,
            transfer_commands::transfer_prepare,
            transfer_commands::transfer_start,
            transfer_commands::transfer_status,
            transfer_commands::transfer_stop,
            transfer_commands::transfer_verify,
            transfer_commands::transfer_resume,
            transfer_commands::transfer_close,
            data_movement::data_movement_endpoints,
            data_movement::data_movement_objects,
            data_movement::data_movement_review,
            data_movement::data_movement_start,
            data_movement::data_movement_status,
            data_movement::data_movement_stop,
            data_movement::data_movement_history,
            data_movement::data_movement_verify,
            data_movement::setups::data_movement_setups_list,
            data_movement::setups::data_movement_setups_save,
            data_movement::setups::data_movement_setups_load,
            data_movement::setups::data_movement_setups_remove,
            workbench::snapshots::apply::migration_apply_status,
            workbench::snapshots::apply::migration_apply_prepare,
            workbench::snapshots::apply::migration_apply_connect,
            workbench::snapshots::apply::migration_apply_check,
            workbench::snapshots::apply::migration_apply_start,
            workbench::snapshots::apply::migration_apply_cancel,
            workbench::snapshots::apply::migration_apply_verify,
            workbench::snapshots::apply::migration_apply_sql,
            workbench::snapshots::apply::migration_apply_evidence,
            workbench::snapshots::apply::migration_apply_close,
            workbench::sqlite_tables::sqlite_table_open,
            workbench::sqlite_tables::sqlite_table_status,
            workbench::sqlite_tables::sqlite_table_page,
            workbench::sqlite_tables::sqlite_table_stage,
            workbench::sqlite_tables::sqlite_table_review,
            workbench::sqlite_tables::sqlite_table_apply,
            workbench::sqlite_tables::sqlite_table_resolve,
            workbench::sqlite_tables::sqlite_table_verify,
            workbench::sqlite_tables::sqlite_table_close,
            workbench::sqlite_tables::sqlite_table_grid,
            workbench::sqlite_catalog::sqlite_catalog_complete,
            workbench::sqlite_catalog::sqlite_catalog_objects,
            workbench::sqlite_catalog::sqlite_catalog_columns,
            workbench::sqlite_editors::sqlite_editor_open,
            workbench::sqlite_editors::sqlite_editor_status,
            workbench::sqlite_editors::sqlite_editor_preview,
            workbench::sqlite_editors::sqlite_editor_format,
            workbench::sqlite_editors::sqlite_editor_run,
            workbench::sqlite_editors::sqlite_editor_page,
            workbench::sqlite_editors::sqlite_editor_cancel,
            workbench::sqlite_editors::sqlite_editor_close,
            workbench::sqlite_catalog::sqlite_catalog_validate,
            workbench::analytics::analytics_open,
            workbench::analytics::analytics_status,
            workbench::analytics::sources::analytics_select,
            workbench::analytics::sources::analytics_review,
            workbench::analytics::sources::analytics_release,
            workbench::analytics::analytics_copy,
            workbench::analytics::analytics_join,
            workbench::analytics::analytics_cancel,
            workbench::analytics::analytics_close,
            workbench::analytics::analytics_definitions,
            workbench::analytics::analytics_save,
            workbench::duckdb_editors::duckdb_editor_open,
            workbench::duckdb_editors::duckdb_editor_status,
            workbench::duckdb_editors::duckdb_editor_preview,
            workbench::duckdb_editors::duckdb_editor_format,
            workbench::duckdb_editors::duckdb_editor_run,
            workbench::duckdb_editors::duckdb_editor_cancel,
            workbench::duckdb_editors::duckdb_editor_page,
            workbench::duckdb_editors::duckdb_editor_close,
            workbench::duckdb_sources::duckdb_source_select,
            workbench::duckdb_sources::duckdb_source_release,
            workbench::duckdb_sources::duckdb_source_open,
            workbench::duckdb_sources::duckdb_source_status,
            workbench::duckdb_sources::duckdb_source_preview,
            workbench::duckdb_sources::duckdb_source_data,
            workbench::duckdb_sources::workbench_disconnect,
            workbench::sqlite_files::sqlite_file_pick,
            workbench::sqlite_files::sqlite_file_admit,
            workbench::sqlite_files::sqlite_file_forget,
            workbench::sqlite_files::sqlite_file_disconnect,
            workbench::sqlite_files::sqlite_sample_open,
            schema_objects,
            schema_columns,
            workbench::catalog::mysql_catalog_complete,
            workbench::catalog::mysql_catalog_objects,
            workbench::catalog::mysql_catalog_columns,
            workbench::mysql_tables::mysql_table_open,
            workbench::mysql_tables::mysql_table_status,
            workbench::mysql_tables::mysql_table_page,
            workbench::mysql_tables::edit::mysql_table_stage,
            workbench::mysql_tables::grid_edit::mysql_table_grid_stage,
            workbench::mysql_tables::edit::mysql_table_review,
            workbench::mysql_tables::edit::mysql_table_apply,
            workbench::mysql_tables::edit::mysql_table_resolve,
            workbench::mysql_tables::edit::mysql_table_verify,
            workbench::mysql_tables::mysql_table_fresh,
            workbench::mysql_tables::mysql_table_close,
            workbench::mysql_editors::mysql_editor_open,
            workbench::mysql_editors::mysql_editor_outline,
            workbench::mysql_editors::mysql_editor_preview,
            workbench::mysql_editors::mysql_editor_validate_format,
            workbench::mysql_editors::mysql_editor_run,
            workbench::mysql_editors::mysql_editor_status,
            workbench::mysql_editors::mysql_editor_page,
            workbench::mysql_editors::mysql_editor_cancel,
            workbench::mysql_editors::mysql_editor_close,
            key_browser::key_scan_start,
            key_browser::key_scan_next,
            key_browser::key_inspect,
            key_browser::hash::key_hash_open,
            key_browser::hash::key_hash_resume,
            key_browser::hash::key_hash_start,
            key_browser::hash::key_hash_next,
            key_browser::hash::key_hash_read,
            key_browser::key_reopen,
            key_browser::editing::key_edit_stage,
            key_browser::editing::key_edit_apply,
            key_browser::editing::key_edit_status,
            key_browser::editing::key_edit_discard,
            key_browser::editing::key_edit_refresh,
            key_browser::editing::key_edit_verify,
            key_browser::grid::key_grid_stage,
            key_browser::grid::key_grid_apply,
            key_browser::grid::key_grid_discard,
            key_browser::grid::key_grid_receipt,
            key_browser::grid::key_grid_verify,
            key_browser::discovery::key_live_diagram,
            mongo_browser::mongo_open,
            mongo_browser::mongo_next,
            mongo_browser::mongo_turn,
            mongo_browser::mongo_cancel,
            mongo_browser::mongo_close,
            mongo_browser::mongo_inspect,
            mongo_browser::aggregation::mongo_aggregate_preview,
            mongo_browser::aggregation::mongo_aggregate_run,
            mongo_browser::aggregation::mongo_aggregate_cancel,
            mongo_browser::editing::mongo_edit_field,
            mongo_browser::editing::mongo_edit_stage,
            mongo_browser::editing::mongo_edit_discard,
            mongo_browser::editing::mongo_edit_apply,
            mongo_browser::editing::mongo_edit_receipt,
            mongo_browser::editing::mongo_edit_rebase,
            mongo_browser::editing::mongo_edit_verify,
            mongo_browser::grid::mongo_grid_stage,
            mongo_browser::grid::mongo_grid_apply,
            mongo_browser::grid::mongo_grid_discard,
            mongo_browser::grid::mongo_grid_receipt,
            mongo_browser::grid::mongo_grid_verify,
            mongo_browser::discovery::mongo_live_diagram,
            mongo_browser::validator::mongo_validator_read,
            mongo_browser::validator::mongo_validator_stage,
            mongo_browser::validator::mongo_validator_apply,
            mongo_browser::validator::mongo_validator_discard,
            mongo_browser::validator::mongo_validator_receipt,
            mongo_browser::validator::mongo_validator_verify,
            import_commands::import_pick,
            import_commands::import_release,
            import_commands::import_review,
            import_commands::import_start,
            import_commands::import_list,
            import_commands::import_status,
            import_commands::import_cancel,
            import_commands::import_verify,
            import_commands::import_stop,
            export_commands::export_formats,
            export_commands::export_pick_destination,
            export_commands::export_release_destination,
            export_commands::export_start,
            query_export::query_export_options,
            query_export::query_export_pick_destination,
            query_export::query_export_release_destination,
            query_export::query_export_start,
            export_commands::export_list,
            export_commands::export_job,
            export_commands::export_cancel,
            export_commands::export_check,
            export_commands::export_cleanup,
            table_commands::builder_metadata,
            table_commands::builder_preview,
            table_commands::builder_open_editor,
            table_commands::builder_adopt_editor,
            table_commands::builder_release_editor,
            table_commands::table_open,
            table_commands::table_page,
            table_commands::table_follow,
            table_commands::table_draft,
            table_commands::table_stage,
            table_commands::table_stage_many,
            table_commands::table_discard,
            table_commands::table_rebase,
            table_commands::table_review,
            table_commands::table_apply,
            table_commands::table_receipt,
            table_commands::table_verify,
            table_commands::table_cancel,
            table_commands::table_available,
            table_commands::table_audit,
            table_commands::table_close,
            table_commands::table_close_request,
            editor_commands::editor_release_open,
            editor_commands::editor_open,
            editor_commands::editor_preview,
            editor_commands::editor_describe_parameters,
            editor_commands::editor_describe_estimate,
            editor_commands::editor_estimate,
            editor_commands::editor_estimate_status,
            editor_commands::editor_estimate_json,
            editor_commands::editor_cancel_estimate,
            editor_commands::editor_validate_format,
            editor_commands::editor_start,
            editor_commands::editor_peek,
            editor_commands::editor_cancel,
            editor_commands::editor_page,
            editor_commands::editor_close,
            editor_commands::editor_attached,
            editor_commands::editor_draft_ticket,
            draft_commands::private_draft_list,
            draft_commands::private_draft_prepare,
            draft_commands::private_draft_receipt,
            draft_commands::private_draft_create,
            draft_commands::private_draft_update,
            draft_commands::private_draft_read,
            draft_commands::private_draft_remove,
            draft_commands::private_draft_open,
            draft_commands::private_draft_adopt,
            draft_commands::private_draft_release,
            history_commands::query_history_policy,
            history_commands::query_history_set_policy,
            history_commands::query_history_list,
            history_commands::query_history_detail,
            history_commands::query_history_delete,
            history_commands::query_history_clear,
            history_commands::query_history_open_draft,
            history_commands::query_history_adopt_draft,
            history_commands::query_history_release_draft,
            profile_commands::profiles_list,
            profile_commands::profile_open,
            profile_commands::profile_connect_saved,
            profile_commands::profile_rename,
            profile_commands::profile_remove,
            profile_commands::profile_save,
            profile_commands::profile_discard,
            profile_commands::profile_test,
            profile_commands::profile_select_ca,
            profile_commands::profile_pin,
            profile_commands::profile_connect,
            profile_commands::profile_disconnect,
            profile_commands::profile_credential,
            profile_commands::profile_reconcile
        ]))
        .build(context)
        .map(|#[allow(unused_mut)] mut application| {
            // Nor does it show in the Dock or the menu bar: set before the event loop
            // starts, so it applies from launch.
            #[cfg(target_os = "macos")]
            if smoke_test {
                application.set_activation_policy(tauri::ActivationPolicy::Accessory);
            }
            application
        })
        .expect("DataStratum could not start its native shell")
        .run(|app, event| {
            if let tauri::RunEvent::Ready = event {
                smoke::milestone("event loop ready");
            }
            if let tauri::RunEvent::ExitRequested { .. } = event {
                smoke::milestone("exit request received");
            }
            // Review drafts before asking the scheduler to stop accepting work.
            // Approving the review reissues the normal close, including the job check.
            match &event {
                tauri::RunEvent::WindowEvent {
                    label,
                    event: tauri::WindowEvent::CloseRequested { api, .. },
                    ..
                } if workbench_windows::changes::hold(app, Some(label)) => api.prevent_close(),
                tauri::RunEvent::ExitRequested { api, .. } if workbench_windows::exit_held(app) => {
                    smoke::milestone("exit request held");
                    api.prevent_exit();
                }
                tauri::RunEvent::WindowEvent {
                    label,
                    event: tauri::WindowEvent::CloseRequested { api, .. },
                    ..
                } if workbench_windows::changes::last_window(app, label)
                    && app.state::<schedules::Schedules>().closing_request() =>
                {
                    api.prevent_close();
                    workbench_windows::schedule_exit::ask(app, label);
                }
                _ => {}
            }
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Ready = event {
                // Cmd+Q, Dock > Quit and logout take the same checks as an exit.
                workbench_windows::guard_quit(app);
            }
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Ready = event
                && let Some(window) = app.get_webview_window("main")
            {
                // with_webview supplies the live WKWebView on AppKit's main thread.
                let _ =
                    window.with_webview(|view| unsafe { ds_install_editor_history(view.inner()) });
            }
            if let tauri::RunEvent::Exit = event {
                smoke::milestone("exit entered");
                // Before anything waits: no page request starts anything new from here on,
                // and the process ends even if a wait never does.
                workbench_windows::exit_began(app);
                exit_wait::watchdog();
                // The last usage batch goes while the rest of the exit runs.
                let usage = usage_statistics::exit_started();
                smoke::milestone("exit: usage flush started");
                // Stop every Codex app server and anything it started.
                datastratum_ai_provider::terminate_codex_processes();
                smoke::milestone("exit: Codex processes stopped");
                // Stop running reads, backups and restores, then close every workspace.
                workbench_windows::exiting(app);
                smoke::milestone("work stopped and workspaces closed");
                usage_statistics::exit_finished(usage);
                smoke::milestone("exit finished");
            }
        });
}
