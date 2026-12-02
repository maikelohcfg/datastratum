use datastratum_core::{
    AdminData, AdminError, AdminErrorKind, AdminObservation, AdminPrivilege, AdminReadError,
    AdminScope, AdminScopeKind, AdminServer, AdminSession, AdminSource, FixtureCustomer,
    FixtureDestination, FixtureEntry, FixtureHistoryPage, FixtureKey, FixtureKeyPage, FixtureOrder,
    FixturePhase, FixturePreset, FixturePreview, FixtureReceipt, FixtureRows,
};
use datastratum_core::{
    AiColumn, AiContextEntry, AiDisclosure, AiIndexQuery, AiPhase, AiRecipient, AiTurn, IndexPhase,
    IndexPlanNode, IndexProposal,
};
use datastratum_core::{
    AnalyticsConfig, AnalyticsDataset, AnalyticsDefinition, AnalyticsInput, AnalyticsJob,
    AnalyticsJobState, AnalyticsOperation, AnalyticsOutput, AnalyticsReview, AnalyticsSelection,
    AnalyticsSnapshot,
};
use datastratum_core::{
    BackupCheck, BackupDifference, BackupEndpoint, BackupEntry, BackupOperation, BackupPhase,
    BackupStatus, BackupSummary, BackupTableSample, BackupUtilities,
};
use datastratum_core::{
    BuilderAggregate, BuilderColumnInfo, BuilderEditor, BuilderField, BuilderFilter, BuilderJoin,
    BuilderJoinKind, BuilderJoinPair, BuilderMetadata, BuilderPreview, BuilderProjection,
    BuilderQuery, BuilderRelationInfo, BuilderRelationship, BuilderSide, BuilderSort,
};
use datastratum_core::{
    CapabilityStatus, Column, Document, KeyExpiry, KeyMetadata, MetadataPage, ObjectSummary,
    OperationContext, OperationState, ResultPage, Value, WIRE_VERSION, WorkbenchContext,
    WorkbenchTarget,
};
use datastratum_core::{
    ComparisonClass, ComparisonCounts, ComparisonDetail, ComparisonEvidence, ComparisonKind,
    ComparisonObject, ComparisonObservation, ComparisonPage,
};
use datastratum_core::{
    CustomerCompareEngine, CustomerCompareEntry, CustomerCompareError, CustomerCompareExample,
    CustomerCompareKind, CustomerComparePhase, CustomerCompareResult, CustomerCompareStatus,
    CustomerCompareValues, DesignerBaseline, DesignerColumn, DesignerDefinition, DesignerDraft,
    DesignerError, DesignerErrorKind, DesignerPhase, DesignerSource, DesignerType,
    DesignerVerification, DesignerView,
};
use datastratum_core::{
    DraftTicketKind, MAX_PRIVATE_DRAFT_BYTES, PrivateDraftDocument, PrivateDraftError,
    PrivateDraftErrorKind, PrivateDraftSummary,
};
use datastratum_core::{
    DuckdbEditorBatch, DuckdbEditorResult, DuckdbEditorSnapshot, DuckdbEditorState,
    DuckdbEditorStatement,
};
use datastratum_core::{
    DuckdbSourceChoice, DuckdbSourceError, DuckdbSourceErrorKind, DuckdbSourceKind,
    DuckdbSourcePreview, DuckdbSourceReceipt, DuckdbSourceTable,
};
use datastratum_core::{
    EditorBatch, EditorBinding, EditorCloseError, EditorPage, EditorParameterOccurrence,
    EditorParameterStatement, EditorPlanNode, EditorPlanSnapshot, EditorPlanState, EditorRange,
    EditorScope, EditorSnapshot, EditorStartError, EditorState, EditorStatement, EditorTransaction,
    MAX_EDITOR_BINDING_BYTES, MAX_EDITOR_BINDINGS, MAX_EDITOR_BINDINGS_BYTES,
};
use datastratum_core::{ErDetail, ErKey, ErKeyState, ErPage, ErPair, ErTable};
use datastratum_core::{ExportCapability, ExportDestination, ExportFormat, ExportJob, ExportPhase};
use datastratum_core::{
    FilterOperator, TableApplyReceipt, TableApplyState, TableChangeReview, TableColumnInfo,
    TableDataInfo, TableDataPage, TableDataRow, TableDraft, TableEditAction, TableEditRequest,
    TableFieldEdit, TableFilter, TableForeignKeyInfo, TableNavigation, TableObservation,
    TableQuery, TableReviewParameter, TableReviewStatement, TableSort, TableStagedChange,
    TableVerification,
};
use datastratum_core::{
    HistoryDetail, HistoryEntry, HistoryPage, HistoryPolicy, HistoryStatementKind,
};
use datastratum_core::{
    ImportJob, ImportObservation, ImportObserved, ImportPhase, ImportProblem, ImportReview,
    ImportSelection, ImportSourceField, ImportTargetColumn,
};
use datastratum_core::{
    KeyBrowserError, KeyEditIdentity, KeyEditObservation, KeyEditReceipt, KeyEditReview,
    KeyEditStatus, KeyErrorKind, KeyHashPage, KeyHashRead, KeyHashSource, KeyHashValue,
    KeyInspection, KeyObservation, KeyScanEnd, KeyScanPage, KeyStringPreview,
};
use datastratum_core::{
    KeyProfileEngine, KeyProfileIdentity, KeyProfileSettings, MongoProfileSettings,
    MysqlIdentityState, MysqlProfileEngine, MysqlProfileIdentity, MysqlProfileSettings,
    ProfileCaIdentity, ProfileCheck, ProfileCheckStatus, ProfileDraft, ProfileEngine,
    ProfileEnvironment, ProfileFields, ProfileStorage, ProfileSummary, SshSettings,
};
use datastratum_core::{
    MONGO_MAX_DOCUMENT_BYTES, MONGO_MAX_FILTER_BYTES, MONGO_MAX_PAGE_BYTES, MONGO_MAX_PAGE_ROWS,
    MongoBrowseResponse, MongoCollectionPage, MongoDesktopData, MongoDesktopError,
    MongoDesktopPage, MongoDocumentPage, MongoDocumentSummary, MongoEditField,
    MongoEditObservation, MongoEditReceipt, MongoEditReview, MongoEditStatus, MongoEqualityFilter,
    MongoErrorKind, MongoField, MongoInspection, MongoObservedKind, MongoPageEnd, MongoReadPage,
    MongoSlot,
};
use datastratum_core::{
    McpClient, McpClientsState, McpComparisonGrant, McpComparisonOpen, McpComparisonReview,
    McpGrant, McpPending, McpScope,
};
use datastratum_core::{
    MigrationApplyEvidence, MigrationApplyEvidencePage, MigrationApplyPhase, MigrationApplyStatus,
    MigrationEvidenceSection, MigrationVerification,
};
use datastratum_core::{
    MigrationOmission, MigrationPlanPage, MigrationPlanState, MigrationSection, MigrationSqlPage,
    MigrationStep, MigrationStepKind,
};
use datastratum_core::{
    MongoAggregateEnd, MongoAggregateResult, MongoAggregateRow, MongoAggregateRun,
    MongoAggregateSpec, MongoAggregateStatus,
};
use datastratum_core::{
    MysqlCatalogColumn, MysqlCatalogColumns, MysqlCatalogError, MysqlCatalogErrorKind,
    MysqlCatalogObject, MysqlCatalogObjects, MysqlCatalogSource,
};
use datastratum_core::{
    MysqlEditorBatch, MysqlEditorSnapshot, MysqlEditorStatement, MysqlResultSummary,
};
use datastratum_core::{
    MysqlTableDirection, MysqlTableDraft, MysqlTableField, MysqlTableObservation,
    MysqlTableOutcome, MysqlTableReceipt, MysqlTableResolution, MysqlTableSnapshot,
};
use datastratum_core::{
    SnapshotColumn, SnapshotCoverage, SnapshotDefinitionsPage, SnapshotErrorInfo,
    SnapshotErrorKind, SnapshotIndex, SnapshotJob, SnapshotKey, SnapshotKeyKind, SnapshotPhase,
    SnapshotReceipt, SnapshotReceiptPage, SnapshotSchemasPage, SnapshotSection,
    SnapshotTableSummary, SnapshotTablesPage,
};
use datastratum_core::{
    SqliteCatalogColumn, SqliteCatalogColumns, SqliteCatalogDirection, SqliteCatalogError,
    SqliteCatalogErrorKind, SqliteCatalogObject, SqliteCatalogObjects, SqliteColumnKind,
    SqliteObjectKind,
};
use datastratum_core::{
    SqliteEditorBatch, SqliteEditorResult, SqliteEditorSnapshot, SqliteEditorStatement,
};
use datastratum_core::{
    SqliteFileAccess, SqliteFileChoice, SqliteFileError, SqliteFileErrorKind, SqliteFileIntent,
    SqliteFileReceipt,
};
use datastratum_core::{
    SqliteTableDirection, SqliteTableDraft, SqliteTableField, SqliteTableObservation,
    SqliteTableOutcome, SqliteTableReceipt, SqliteTableResolution, SqliteTableRow,
    SqliteTableSnapshot,
};
use datastratum_core::{
    TransferDifference, TransferEndpoint, TransferEntry, TransferMapping, TransferPhase,
    TransferProof, TransferRangeProof, TransferReceiptSummary, TransferStatus, TransferTables,
};
use std::{env, fs, io, path::PathBuf};
use ts_rs::{Config, TS};

fn main() -> io::Result<()> {
    let destination =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../packages/contracts/src/index.ts");
    let config = Config::new();
    let types = [
        AiIndexQuery::decl(&config),
        IndexPlanNode::decl(&config),
        IndexPhase::decl(&config),
        IndexProposal::decl(&config),
        AiColumn::decl(&config),
        McpPending::decl(&config),
        McpGrant::decl(&config),
        McpComparisonReview::decl(&config),
        McpComparisonGrant::decl(&config),
        McpComparisonOpen::decl(&config),
        McpClient::decl(&config),
        McpScope::decl(&config),
        McpClientsState::decl(&config),
        AiRecipient::decl(&config),
        AiContextEntry::decl(&config),
        AiDisclosure::decl(&config),
        AiTurn::decl(&config),
        AiPhase::decl(&config),
        BackupOperation::decl(&config),
        BackupPhase::decl(&config),
        BackupEndpoint::decl(&config),
        BackupUtilities::decl(&config),
        BackupSummary::decl(&config),
        BackupEntry::decl(&config),
        ErTable::decl(&config),
        ErKeyState::decl(&config),
        ErKey::decl(&config),
        FixtureCustomer::decl(&config),
        FixtureOrder::decl(&config),
        FixtureRows::decl(&config),
        FixtureKey::decl(&config),
        FixtureDestination::decl(&config),
        FixturePreset::decl(&config),
        FixturePhase::decl(&config),
        FixturePreview::decl(&config),
        FixtureReceipt::decl(&config),
        FixtureEntry::decl(&config),
        FixtureHistoryPage::decl(&config),
        FixtureKeyPage::decl(&config),
        CustomerCompareEntry::decl(&config),
        CustomerCompareEngine::decl(&config),
        CustomerCompareError::decl(&config),
        CustomerComparePhase::decl(&config),
        CustomerCompareKind::decl(&config),
        CustomerCompareValues::decl(&config),
        CustomerCompareExample::decl(&config),
        CustomerCompareResult::decl(&config),
        CustomerCompareStatus::decl(&config),
        DesignerSource::decl(&config),
        DesignerType::decl(&config),
        DesignerDraft::decl(&config),
        DesignerColumn::decl(&config),
        DesignerDefinition::decl(&config),
        DesignerBaseline::decl(&config),
        DesignerPhase::decl(&config),
        DesignerVerification::decl(&config),
        DesignerErrorKind::decl(&config),
        DesignerError::decl(&config),
        DesignerView::decl(&config),
        AdminSource::decl(&config),
        AdminServer::decl(&config),
        AdminSession::decl(&config),
        AdminScopeKind::decl(&config),
        AdminPrivilege::decl(&config),
        AdminScope::decl(&config),
        AdminErrorKind::decl(&config),
        AdminError::decl(&config),
        AdminReadError::decl(&config),
        AdminData::decl(&config),
        AdminObservation::decl(&config),
        ErPair::decl(&config),
        ErPage::decl(&config),
        ErDetail::decl(&config),
        BackupCheck::decl(&config),
        BackupDifference::decl(&config),
        BackupTableSample::decl(&config),
        BackupStatus::decl(&config),
        TransferPhase::decl(&config),
        TransferEndpoint::decl(&config),
        TransferReceiptSummary::decl(&config),
        TransferEntry::decl(&config),
        TransferTables::decl(&config),
        TransferMapping::decl(&config),
        TransferDifference::decl(&config),
        TransferProof::decl(&config),
        TransferRangeProof::decl(&config),
        TransferStatus::decl(&config),
        SnapshotCoverage::decl(&config),
        SnapshotKeyKind::decl(&config),
        SnapshotColumn::decl(&config),
        SnapshotKey::decl(&config),
        SnapshotIndex::decl(&config),
        SnapshotReceipt::decl(&config),
        SnapshotErrorKind::decl(&config),
        SnapshotErrorInfo::decl(&config),
        SnapshotPhase::decl(&config),
        SnapshotJob::decl(&config),
        SnapshotReceiptPage::decl(&config),
        SnapshotSchemasPage::decl(&config),
        SnapshotTableSummary::decl(&config),
        SnapshotTablesPage::decl(&config),
        SnapshotSection::decl(&config),
        SnapshotDefinitionsPage::decl(&config),
        ComparisonKind::decl(&config),
        ComparisonClass::decl(&config),
        ComparisonObject::decl(&config),
        ComparisonObservation::decl(&config),
        ComparisonCounts::decl(&config),
        ComparisonPage::decl(&config),
        ComparisonEvidence::decl(&config),
        ComparisonDetail::decl(&config),
        MigrationPlanState::decl(&config),
        MigrationSection::decl(&config),
        MigrationStepKind::decl(&config),
        MigrationStep::decl(&config),
        MigrationOmission::decl(&config),
        MigrationPlanPage::decl(&config),
        MigrationSqlPage::decl(&config),
        MigrationApplyPhase::decl(&config),
        MigrationVerification::decl(&config),
        MigrationApplyStatus::decl(&config),
        MigrationEvidenceSection::decl(&config),
        MigrationApplyEvidence::decl(&config),
        MigrationApplyEvidencePage::decl(&config),
        SqliteCatalogDirection::decl(&config),
        SqliteObjectKind::decl(&config),
        SqliteColumnKind::decl(&config),
        SqliteCatalogObject::decl(&config),
        SqliteCatalogColumn::decl(&config),
        SqliteCatalogObjects::decl(&config),
        SqliteCatalogColumns::decl(&config),
        SqliteCatalogErrorKind::decl(&config),
        SqliteCatalogError::decl(&config),
        SqliteEditorResult::decl(&config),
        SqliteEditorStatement::decl(&config),
        SqliteEditorBatch::decl(&config),
        SqliteEditorSnapshot::decl(&config),
        SqliteTableField::decl(&config),
        SqliteTableRow::decl(&config),
        SqliteTableDraft::decl(&config),
        SqliteTableOutcome::decl(&config),
        SqliteTableObservation::decl(&config),
        SqliteTableReceipt::decl(&config),
        SqliteTableSnapshot::decl(&config),
        SqliteTableDirection::decl(&config),
        SqliteTableResolution::decl(&config),
        DuckdbSourceKind::decl(&config),
        AnalyticsInput::decl(&config),
        AnalyticsDataset::decl(&config),
        AnalyticsSelection::decl(&config),
        AnalyticsReview::decl(&config),
        AnalyticsConfig::decl(&config),
        AnalyticsOutput::decl(&config),
        AnalyticsOperation::decl(&config),
        AnalyticsJobState::decl(&config),
        AnalyticsJob::decl(&config),
        AnalyticsDefinition::decl(&config),
        AnalyticsSnapshot::decl(&config),
        DuckdbSourceChoice::decl(&config),
        DuckdbSourceTable::decl(&config),
        DuckdbSourceReceipt::decl(&config),
        DuckdbSourcePreview::decl(&config),
        DuckdbSourceErrorKind::decl(&config),
        DuckdbSourceError::decl(&config),
        DuckdbEditorState::decl(&config),
        DuckdbEditorResult::decl(&config),
        DuckdbEditorStatement::decl(&config),
        DuckdbEditorBatch::decl(&config),
        DuckdbEditorSnapshot::decl(&config),
        SqliteFileIntent::decl(&config),
        SqliteFileAccess::decl(&config),
        SqliteFileChoice::decl(&config),
        SqliteFileReceipt::decl(&config),
        SqliteFileError::decl(&config),
        SqliteFileErrorKind::decl(&config),
        Column::decl(&config),
        Value::decl(&config),
        ResultPage::decl(&config),
        Document::decl(&config),
        KeyExpiry::decl(&config),
        KeyMetadata::decl(&config),
        KeyScanEnd::decl(&config),
        KeyScanPage::decl(&config),
        KeyObservation::decl(&config),
        KeyStringPreview::decl(&config),
        KeyInspection::decl(&config),
        KeyHashSource::decl(&config),
        KeyHashPage::decl(&config),
        KeyHashValue::decl(&config),
        KeyHashRead::decl(&config),
        KeyEditReview::decl(&config),
        KeyEditStatus::decl(&config),
        KeyEditReceipt::decl(&config),
        KeyEditIdentity::decl(&config),
        KeyEditObservation::decl(&config),
        KeyErrorKind::decl(&config),
        KeyBrowserError::decl(&config),
        CapabilityStatus::decl(&config),
        OperationContext::decl(&config),
        MongoEqualityFilter::decl(&config),
        MongoCollectionPage::decl(&config),
        MongoPageEnd::decl(&config),
        MongoDocumentPage::decl(&config),
        MongoReadPage::decl(&config),
        MongoBrowseResponse::decl(&config),
        MongoSlot::decl(&config),
        MongoDocumentSummary::decl(&config),
        MongoDesktopData::decl(&config),
        MongoDesktopPage::decl(&config),
        MongoField::decl(&config),
        MongoInspection::decl(&config),
        MongoErrorKind::decl(&config),
        MongoDesktopError::decl(&config),
        MongoEditField::decl(&config),
        MongoEditReview::decl(&config),
        MongoObservedKind::decl(&config),
        MongoEditObservation::decl(&config),
        MongoEditStatus::decl(&config),
        MongoEditReceipt::decl(&config),
        MongoAggregateSpec::decl(&config),
        MongoAggregateRow::decl(&config),
        MongoAggregateEnd::decl(&config),
        MongoAggregateResult::decl(&config),
        MongoAggregateStatus::decl(&config),
        MongoAggregateRun::decl(&config),
        ObjectSummary::decl(&config),
        MetadataPage::decl(&config),
        MysqlCatalogSource::decl(&config),
        MysqlCatalogObject::decl(&config),
        MysqlCatalogColumn::decl(&config),
        MysqlCatalogObjects::decl(&config),
        MysqlCatalogColumns::decl(&config),
        MysqlCatalogErrorKind::decl(&config),
        MysqlCatalogError::decl(&config),
        MysqlResultSummary::decl(&config),
        MysqlEditorStatement::decl(&config),
        MysqlEditorBatch::decl(&config),
        MysqlEditorSnapshot::decl(&config),
        MysqlTableField::decl(&config),
        MysqlTableDraft::decl(&config),
        MysqlTableOutcome::decl(&config),
        MysqlTableObservation::decl(&config),
        MysqlTableReceipt::decl(&config),
        MysqlTableSnapshot::decl(&config),
        MysqlTableDirection::decl(&config),
        MysqlTableResolution::decl(&config),
        WorkbenchTarget::decl(&config),
        WorkbenchContext::decl(&config),
        ProfileEnvironment::decl(&config),
        ProfileEngine::decl(&config),
        KeyProfileEngine::decl(&config),
        KeyProfileSettings::decl(&config),
        KeyProfileIdentity::decl(&config),
        ProfileCaIdentity::decl(&config),
        MongoProfileSettings::decl(&config),
        ProfileStorage::decl(&config),
        SshSettings::decl(&config),
        ProfileFields::decl(&config),
        ProfileSummary::decl(&config),
        ProfileDraft::decl(&config),
        ProfileCheckStatus::decl(&config),
        MysqlProfileEngine::decl(&config),
        MysqlProfileSettings::decl(&config),
        MysqlIdentityState::decl(&config),
        MysqlProfileIdentity::decl(&config),
        ProfileCheck::decl(&config),
        OperationState::decl(&config),
        EditorScope::decl(&config),
        EditorRange::decl(&config),
        EditorParameterOccurrence::decl(&config),
        EditorParameterStatement::decl(&config),
        EditorBinding::decl(&config),
        EditorTransaction::decl(&config),
        EditorState::decl(&config),
        EditorStatement::decl(&config),
        EditorBatch::decl(&config),
        EditorSnapshot::decl(&config),
        EditorPlanState::decl(&config),
        EditorPlanNode::decl(&config),
        EditorPlanSnapshot::decl(&config),
        EditorStartError::decl(&config),
        EditorCloseError::decl(&config),
        EditorPage::decl(&config),
        HistoryPolicy::decl(&config),
        HistoryStatementKind::decl(&config),
        HistoryEntry::decl(&config),
        HistoryDetail::decl(&config),
        HistoryPage::decl(&config),
        PrivateDraftSummary::decl(&config),
        PrivateDraftDocument::decl(&config),
        PrivateDraftErrorKind::decl(&config),
        PrivateDraftError::decl(&config),
        DraftTicketKind::decl(&config),
        FilterOperator::decl(&config),
        BuilderSide::decl(&config),
        BuilderField::decl(&config),
        BuilderJoinKind::decl(&config),
        BuilderJoin::decl(&config),
        BuilderAggregate::decl(&config),
        BuilderProjection::decl(&config),
        BuilderFilter::decl(&config),
        BuilderSort::decl(&config),
        BuilderQuery::decl(&config),
        BuilderColumnInfo::decl(&config),
        BuilderRelationInfo::decl(&config),
        BuilderJoinPair::decl(&config),
        BuilderRelationship::decl(&config),
        BuilderMetadata::decl(&config),
        BuilderEditor::decl(&config),
        BuilderPreview::decl(&config),
        TableFilter::decl(&config),
        TableSort::decl(&config),
        TableQuery::decl(&config),
        TableColumnInfo::decl(&config),
        TableForeignKeyInfo::decl(&config),
        TableDataInfo::decl(&config),
        TableDataRow::decl(&config),
        TableDataPage::decl(&config),
        datastratum_core::TableReadError::decl(&config),
        TableFieldEdit::decl(&config),
        TableEditRequest::decl(&config),
        TableEditAction::decl(&config),
        TableStagedChange::decl(&config),
        TableDraft::decl(&config),
        TableReviewParameter::decl(&config),
        TableReviewStatement::decl(&config),
        TableChangeReview::decl(&config),
        TableApplyState::decl(&config),
        TableApplyReceipt::decl(&config),
        TableNavigation::decl(&config),
        TableObservation::decl(&config),
        TableVerification::decl(&config),
        ExportFormat::decl(&config),
        ExportCapability::decl(&config),
        ExportDestination::decl(&config),
        ExportPhase::decl(&config),
        ExportJob::decl(&config),
        ImportSourceField::decl(&config),
        ImportTargetColumn::decl(&config),
        ImportSelection::decl(&config),
        ImportProblem::decl(&config),
        ImportReview::decl(&config),
        ImportPhase::decl(&config),
        ImportObserved::decl(&config),
        ImportObservation::decl(&config),
        ImportJob::decl(&config),
    ];
    let mut output = format!(
        "// Generated by cargo run -p datastratum-core --example bindings\n\nexport const WIRE_VERSION = {WIRE_VERSION} as const;\n\
         export const MAX_EDITOR_BINDINGS = {MAX_EDITOR_BINDINGS} as const;\n\
         export const MAX_EDITOR_BINDING_BYTES = {MAX_EDITOR_BINDING_BYTES} as const;\n\
         export const MAX_EDITOR_BINDINGS_BYTES = {MAX_EDITOR_BINDINGS_BYTES} as const;\n\
         export const MAX_PRIVATE_DRAFT_BYTES = {MAX_PRIVATE_DRAFT_BYTES} as const;\n\
         export const MONGO_MAX_PAGE_ROWS = {MONGO_MAX_PAGE_ROWS} as const;\n\
         export const MONGO_MAX_PAGE_BYTES = {MONGO_MAX_PAGE_BYTES} as const;\n\
         export const MONGO_MAX_DOCUMENT_BYTES = {MONGO_MAX_DOCUMENT_BYTES} as const;\n\
         export const MONGO_MAX_FILTER_BYTES = {MONGO_MAX_FILTER_BYTES} as const;\n"
    );
    for declaration in types {
        output.push_str("\nexport ");
        for line in declaration.lines() {
            output.push_str(line.trim_end());
            output.push('\n');
        }
    }
    let args: Vec<_> = env::args().skip(1).collect();
    match args.as_slice() {
        [] => {
            fs::create_dir_all(destination.parent().expect("bindings directory"))?;
            fs::write(destination, output)
        }
        [flag] if flag == "--check" => {
            if fs::read_to_string(destination)?.replace("\r\n", "\n") == output {
                Ok(())
            } else {
                Err(io::Error::other(
                    "TypeScript contracts are stale; regenerate bindings",
                ))
            }
        }
        _ => Err(io::Error::other("usage: bindings [--check]")),
    }
}
