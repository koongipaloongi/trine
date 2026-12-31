# Web apps

A Trine program can answer a browser: pages, forms, files, and data kept in a
[database](DATABASE.md). It behaves the same interpreted, on the VM and compiled.

> **There is no login.** Whoever can reach the app can use all of it. By default that is only the
> computer it runs on. If you open it to a network, it is open to everyone on that network, and what
> is sent isn't encrypted. Put it behind a server that does HTTPS and sign-in first.

## A first app

```
fn page(db: Db, req: Request) -> Result[Response, Str]:
  match (req.method, req.path):
    ("GET", "/") =>
      let rows = query(db, "select title from todo order by id", [])?
      Ok(html_page("To do", [
        tag("ul", {}, [tag("li", {}, [text(row_str(r, "title") ?? "")]) for r in rows]),
        tag("form", {"method": "post"}, [
          tag("input", {"name": "title"}, []), tag("button", {}, [text("Add")])])]))
    ("POST", "/") =>
      execute(db, "insert into todo(title) values (?)", [DStr(form(req, "title") ?? "")])?
      Ok(redirect("/"))
    _ => Ok(not_found())

fn start(sys: Sys) -> Result[Unit, Str]:
  let db = open_db(dir(sys, "data")?, "todo.db")?
  execute(db, "create table if not exists todo(id integer primary key, title text)", [])?
  serve(listen(sys, 8080)?, fn(req) => page(db, req))

fn main(sys):
  match start(sys):
    Ok(_) => print("stopped")
    Err(why) => print(why)
```

Make a folder called `data`, then:

```
trine run todo.tr --allow-listen=8080 --allow-write=data
```

Open http://127.0.0.1:8080. Ctrl-C finishes the request in hand and stops; a second Ctrl-C stops at
once. A larger example is `examples/tools/approvals.tr`.

## Permission to listen

| | who can reach it |
|---|---|
| `--allow-listen=8080` | this computer only |
| `--allow-listen=0.0.0.0:8080` | the network |

`--untrusted` refuses the second, and its time limit stops a server as it stops any program. Port 0
takes any free port; `l.port` says which.

## Requests

`Request` has `method`, `path` (decoded, without what follows the `?`), `query` (a `Map`), `headers`
(names in lower case) and `body`.

| | |
|---|---|
| `form(req, "title")` | a field of a sent form, or `None` |
| `form_all(req, "tag")` | every value of that name, as from checkboxes |
| `header(req, "Accept")` | a header; upper and lower case don't matter |
| `cookie(req, "name")` | a cookie |

A body is text: file uploads aren't supported. A `HEAD` request reaches the handler as a `GET`, and
its reply is sent without the body.

## Replies

| | |
|---|---|
| `html_page(title, pieces)` | a page |
| `text_response(s)`, `json_response(j)` | plain text; JSON |
| `redirect("/list")` | go there; after a form, so that reloading doesn't send it twice |
| `not_found()` | 404 |
| `send_file(d, name)` | a file of a `Dir`, by the rules `read_file` has; names starting with a dot aren't served |
| `with_header(r, name, value)`, `set_cookie(r, name, value)` | the reply with one more |

`r.with(status: 201)` changes the status. `url_encode` makes any text safe inside an address.

## Pages

`text(s)` is text: `<` and quotes are shown, never run. `tag(name, attributes, inside)` is an element.
`raw_html(s)` is HTML as it stands. Use it only for what is written in your program: it is the one way
for a visitor's text to become part of the page, and searching for `raw_html` finds every use.

`tag` stops with an error for attributes that are scripts (`onclick`, `srcdoc`) and for text inside
`<script>` and `<style>`; an address such as `javascript:...` becomes `#`. Put scripts in files and
serve them with `send_file`.

## When a handler fails

An `Err` or a runtime error answers "500 Something went wrong." The reason goes to the error output
only, an unfinished `transaction` is undone, and the app keeps going. The limits (`--max-time` and the
rest) and `exit` still end the program.

## Testing without a network

A handler is an ordinary function, so `trine test` can call it:

```
test "adding":
  match page(db, fake_form("/", {"title": "milk"})):
    Ok(r) => assert_eq(r.status, 303)
    Err(why) => assert(false, why)
```

`fake_request("GET", "/?page=2")` makes up any other request. With `fake_dir({})` (TESTING.md) the
database is a pretend one too.

## What is refused, always

| | |
|---|---|
| a form or other change sent by another website's page | 403 |
| any host name but this computer's, when only this computer may connect | 403: stops a web page that points its own name at your computer |
| two lengths, a chunked body, a header in two pieces, control characters | 400 or 411: requests that servers read differently are how one is hidden inside another |
| more than 16 KB or 100 lines of headers | 431 |
| a body over 1 MB | 413; `l.with(max_body: 5000000)` changes it |
| a request that takes over 10 seconds to arrive | the connection is closed |

Each connection carries one request and is closed. 256 can be open at once; more wait.

Every reply carries a content policy that allows only the app's own scripts and pictures, and headers
against framing and type guessing. `with_header` replaces them by name.

## What it isn't for

Requests are handled one at a time, so a slow handler delays the others: right for a tool a team uses,
not for a busy public site. Someone determined can keep all 256 connections busy. There is no HTTPS,
no login, no file upload and no live connection (WebSocket).
In WebAssembly `listen` gives an `Err`.
