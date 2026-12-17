use datastratum_sqlserver::{
    Batch, CatalogColumn, CatalogObject, Error, Execution, Identity, Kind, Objects, ResultSet,
    SetSummary, SqlServerOpened, Transaction,
    grid::{GRID_EDIT_LIMIT, GridDirection, GridOpened, GridPage, GridReceipt, GridVerification},
};
use std::{env, fs, io, path::Path};
use ts_rs::{Config, TS};

fn main() -> io::Result<()> {
    bindings(&env::args().skip(1).collect::<Vec<_>>())
}

#[test]
fn checked_in_contract_is_current() -> io::Result<()> {
    bindings(&["--check".to_owned()])
}

fn bindings(args: &[String]) -> io::Result<()> {
    let destination =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packages/contracts/src/sqlserver.ts");
    let config = Config::default();
    let mut output = String::from(
        "// Generated from datastratum-sqlserver. Run cargo run -p datastratum-sqlserver --example bindings.\nimport type { Column, Value, TableApplyState, TableDataInfo, TableDataRow } from \"./index\";\n",
    );
    output.push_str(&format!(
        "\nexport const SQL_SERVER_GRID_EDIT_LIMIT = {GRID_EDIT_LIMIT};\n"
    ));
    for declaration in [
        Identity::decl(&config),
        Transaction::decl(&config),
        Kind::decl(&config),
        Error::decl(&config),
        CatalogObject::decl(&config),
        CatalogColumn::decl(&config),
        Objects::decl(&config),
        ResultSet::decl(&config),
        Batch::decl(&config),
        SetSummary::decl(&config),
        Execution::decl(&config),
        SqlServerOpened::decl(&config),
        GridDirection::decl(&config),
        GridPage::decl(&config),
        GridOpened::decl(&config),
        GridReceipt::decl(&config),
        GridVerification::decl(&config),
    ] {
        output.push_str("\nexport ");
        output.push_str(declaration.trim_end());
        output.push('\n');
    }
    match args {
        [] => fs::write(destination, output),
        [flag] if flag == "--check" => {
            if fs::read_to_string(destination)?.replace("\r\n", "\n") != output {
                return Err(io::Error::other("SQL Server TypeScript bindings are stale"));
            }
            Ok(())
        }
        _ => Err(io::Error::other("usage: bindings [--check]")),
    }
}
