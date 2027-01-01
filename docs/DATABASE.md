# A database

`open_db` keeps data in one file, by SQLite: the system's own, which Windows and macOS have and most
Linux systems do (otherwise install `libsqlite3-0` or `sqlite-libs`). Nothing is bundled with Trine, and
your system's updates keep it safe.

```
let db = open_db(dir(sys, "data")?, "shop.db")?
execute(db, "create table if not exists item(id integer primary key, name text, price real)", [])?
execute(db, "insert into item(name, price) values (?, ?)", [DStr("lamp"), DFloat(19.5)])?
for r in query(db, "select name, price from item where price < ?", [DInt(50)])?:
  print(row_str(r, "name"), row_float(r, "price"))
```

| | |
|---|---|
| `open_db(d, name)` | the database in that file of the `Dir`, made if it isn't there (not in a read-only `Dir`) |
| `query(db, sql, values)` | the rows, as a `List[Row]` |
| `execute(db, sql, values)` | a change; how many rows it touched |
| `transaction(db, f)` | all of what `f` does, or none of it if it gives an `Err` or fails |
| `row_str`, `row_int`, `row_float` | a column's value; `None` if it is null, another kind, or not there |
| `row_cell(r, column)` | the value as a `Cell`: `DNull`, `DInt(n)`, `DFloat(x)` or `DStr(s)` |

All but the last two rows give a `Result`, with SQLite's own message when it refuses.

## The SQL is written in the program

The SQL must be a string literal or a `const`. Anything else doesn't compile:

```
query(db, f"select * from item where name = '{name}'", [])
```

```
error: the SQL must be written out here, as text or a `const`: put a `?` where a value goes, ...
```

Put a `?` where each value goes, and the values in the list. A value is then only ever a value, so
nobody can type SQL into your program ("SQL injection"). The price is that a table's or column's name can't be
chosen while the program runs.

## It stays in its folder

The file must be inside the `Dir`, by the rules every file has (CAPABILITIES.md). SQL that would reach
another file is refused: `attach`, `vacuum`, extensions, and every `pragma`. Temporary data is kept in memory. Next to the file SQLite may keep a `-journal`
file while it saves: leave it there, it is what makes a crash harmless.

## Good to know

- Foreign keys are enforced. One statement is run at a time.
- If another program is saving, yours waits up to 5 seconds, then gets `Err("database is locked")`.
- Binary columns can't be read. A `Bool` is kept as an `Int`, a date as a `Str` or an `Int`.
- An answer is read whole: use `limit` for large tables.
- A task can't hold a database. In WebAssembly `open_db` gives an `Err`.
