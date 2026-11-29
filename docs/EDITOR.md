# Editor support: `trine lsp` (32a, 32b, 33a)

`trine lsp` is a language server on stdin/stdout (LSP, full-document sync). It gives:

- **Diagnostics** as you type: the first error and every lint warning, with the same codes and
  messages as `trine check --json` (one source of truth: the server parses that JSON back).
  Errors inside an imported file are shown on line 1, naming the file and position.
- **Hover**: the inferred type of the variable under the cursor (the nearest `let`/`var`/`for`
  binding above it), of a function (`fn area : (Shape) -> Float`), or what a constructor builds.
- **Inlay hints**: `: Type` after every unannotated `let`/`var`/`for` name, and the full
  signature at the end of every function header that leaves a type out.

- **Go to definition** for functions, types, constructors and traits (including the ones in
  imported modules, opened at their file and line), local variables (the binding above the
  cursor) and parameters.

Hover, hints and definitions use the last version of the buffer that type-checked, so they don't flicker
away while a line is half-typed.

## Neovim (0.10+)

```lua
vim.filetype.add({ extension = { tr = "trine" } })
vim.api.nvim_create_autocmd("FileType", { pattern = "trine", callback = function()
  vim.lsp.start({ name = "trine", cmd = { "trine", "lsp" }, root_dir = vim.fn.getcwd() })
  vim.lsp.inlay_hint.enable(true)
end })
```

## VS Code

Any generic LSP client extension works; point it at the command `trine lsp` for `*.tr` files.

## Helix (`languages.toml`)

```toml
[[language]]
name = "trine"
file-types = ["tr"]
language-servers = ["trine"]

[language-server.trine]
command = "trine"
args = ["lsp"]
```

Not yet: incremental re-checking (32d), ownership/copy hints (33b).
