#!/usr/bin/env python3
"""Brings the desktop devel Store to the working tree's schema, so the app does not rebuild it.

Usage: convert-devel-store.py [STORE]    (default: the devel Store)

Run it after a branch that already raised STORE_VERSION changes STORE_SCHEMA again. Tables
whose columns differ from the schema are created anew and keep the columns they share with
it, tables and indexes the schema lacks go, and user_version becomes the tree's STORE_VERSION.
It moves no data between tables: a Store of the version before the branch's takes the app's
own step. When tables change, the devel app must be closed and a copy is kept beside the
Store first. The lyrics search tables stay as they are (they need Rufin's tokenizer).
"""
import os
import pathlib
import re
import sqlite3
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parents[1]
STORE = (pathlib.Path(os.environ.get("XDG_DATA_HOME") or pathlib.Path.home() / ".local/share")
         / "rufin.devel/store/rufin-library.sqlite")
COLUMNS = 'SELECT name,type,"notnull",dflt_value,pk FROM pragma_table_info(?) ORDER BY cid'
OBJECTS = ("SELECT type,name,tbl_name,sql FROM sqlite_schema "
           "WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite_%' ORDER BY rowid")


def main():
    store = pathlib.Path(sys.argv[1]) if len(sys.argv) > 1 else STORE
    text = (ROOT / "crates/library/src/schema.rs").read_text()
    version = int(re.search(r"STORE_VERSION: i64 = (\d+);", text).group(1))
    start = text.index('STORE_SCHEMA: &str = r#"') + len('STORE_SCHEMA: &str = r#"')
    new = sqlite3.connect(":memory:")
    new.executescript(text[start:text.index('"#;', start)])
    old = sqlite3.connect(store, isolation_level=None)
    objects = new.execute(OBJECTS).fetchall()
    stored = old.execute(OBJECTS).fetchall()
    names = {name for _, name, _, _ in objects}
    shape = lambda db, table: db.execute(COLUMNS, (table,)).fetchall()
    tables = [(name, sql) for kind, name, _, sql in objects
              if kind == "table" and shape(old, name) != shape(new, name)]
    gone = [(kind, name) for kind, name, table, _ in stored
            if name not in names and not table.startswith("lyrics_fts")]
    indexes = [(name, sql) for kind, name, table, sql in objects if kind == "index"
               and (table in dict(tables) or (kind, name, table, sql) not in stored)]
    before = old.execute("PRAGMA user_version").fetchone()[0]
    if not tables and not gone and not indexes:
        old.execute(f"PRAGMA user_version={version}")
        print(f"{store}: schema {before} -> {version}, no table differs")
        return
    if store == STORE and subprocess.run(["pgrep", "-x", "rufin"], capture_output=True).returncode == 0:
        sys.exit("the devel app is running; close it first")
    copy = sqlite3.connect(f"{store}.before-convert")
    old.backup(copy)
    copy.close()
    for statement in ("PRAGMA foreign_keys=OFF", "PRAGMA legacy_alter_table=ON", "BEGIN IMMEDIATE"):
        old.execute(statement)
    for kind, name in gone:
        old.execute(f'DROP {kind} IF EXISTS "{name}"')
    for table, sql in tables:
        kept = [column[0] for column in shape(old, table)]
        for kind, name, owner, _ in stored:
            if kind == "index" and owner == table:
                old.execute(f'DROP INDEX IF EXISTS "{name}"')
        if kept:
            old.execute(f'ALTER TABLE "{table}" RENAME TO "recovered_{table}"')
        old.execute(sql)
        shared = ",".join(f'"{column[0]}"' for column in shape(new, table) if column[0] in kept)
        if shared:
            old.execute(f'INSERT INTO "{table}"({shared}) SELECT {shared} FROM "recovered_{table}"')
        if kept:
            old.execute(f'DROP TABLE "recovered_{table}"')
    for name, sql in indexes:
        old.execute(f'DROP INDEX IF EXISTS "{name}"')
        old.execute(sql)
    dangling = len(old.execute("PRAGMA foreign_key_check").fetchall())
    old.execute(f"PRAGMA user_version={version}")
    old.execute("COMMIT")
    # The Catalog image is of the Store before the change.
    store.with_suffix(".image").unlink(missing_ok=True)
    print(f"{store}: schema {before} -> {version}, tables {[name for name, _ in tables]}, "
          f"dropped {[name for _, name in gone]}, indexes {[name for name, _ in indexes]}, "
          f"{dangling} dangling references, copy at {store}.before-convert")


if __name__ == "__main__":
    main()
