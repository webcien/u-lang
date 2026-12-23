# U Language for Visual Studio Code

Official Visual Studio Code extension for U Language.

## Features

- **Syntax Highlighting** — Full syntax highlighting for U Language, including f-strings (`f"..."`), native tuples, `macro_rules!`, `dyn Trait`, and scientific notation float literals (`1.0e-15`)
- **Language Server** — IntelliSense, code completion (including tuple `.0`/`.1` field completions), hover, and real compiler diagnostics
- **Go to Definition & Document Symbols** — Navigate functions, structs, traits, and actors
- **Formatting** — Operator- and comment-safe formatting via `u-lsp`
- **Snippets** — Common constructs (`main`, `fn`, `actor`, `if`, `for`, …)
- **Build / Run / Check commands** — Compile and run directly from the editor
- **Debugging (`u-dap`)** — Set breakpoints and press **F5** to debug `.ul` programs directly in VS Code (with tuple/enum pretty formatting)

## Installation

### From VSIX

1. Download the latest `.vsix` file from the [releases page](https://github.com/webcien/u-lang/releases)
2. Open VS Code
3. Go to Extensions (Ctrl+Shift+X)
4. Click the "..." menu and select "Install from VSIX..."
5. Select the downloaded `.vsix` file

### From Source

```bash
cd editors/vscode
npm install
npm run compile
npm run package
code --install-extension u-language-1.0.0-rc.1.vsix
```

`npm run package` runs `npx --yes @vscode/vsce package --no-dependencies` to produce a standalone `.vsix` bundle (`u-language-1.0.0-rc.1.vsix`).

## Requirements

- U Language compiler (`ul`) installed and in PATH
- U Language Server (`u-lsp`) installed and in PATH
- U Debug Adapter (`u-dap`) installed and in PATH (for debugging)

## Configuration

You can configure the extension in VS Code settings:

```json
{
  "u.lsp.path": "/path/to/u-lsp",
  "u.compiler.path": "/path/to/ul",
  "u.dap.path": "/path/to/u-dap"
}
```

## Commands

Open the Command Palette (Ctrl+Shift+P) and run:

- **U: Build** — Compile the current file
- **U: Run** — Compile and run the current file
- **U: Check** — Type-check without producing output
- **U: Test File** — Run tests in the current file
- **U: Lint File** — Run static lint checks on the current file

## CLI Tools

The `ul` CLI also provides:

- `ul doc` — Generate Markdown/HTML documentation
- `ul repl` — Interactive U Language REPL
- `ul profile` — Profile compiled U programs
- `ul build --emit-llvm` — Emit textual LLVM IR (`.ll`)
- `--no-cache` — Bypass the incremental build cache (`target/u-cache/`)

## Debugging

You can debug any open `.ul` file directly with `u-dap`:

1. Set one or more breakpoints in the gutter of a `.ul` file.
2. Press **F5** to launch the debugger — no `launch.json` is required for single-file debugging.

To customize launch options, create a `.vscode/launch.json` file:

```json
{
  "version": "0.2.0",
  "configurations": [
    {
      "type": "u",
      "request": "launch",
      "name": "Debug U Program",
      "program": "${file}",
      "cwd": "${workspaceFolder}",
      "stopOnEntry": false
    }
  ]
}
```

If `u-dap` is not on your `PATH`, set `"u.dap.path"` in your VS Code settings to the path of the `u-dap` executable.

## Usage

1. Create a new file with `.ul` extension
2. Start typing U code
3. Enjoy syntax highlighting, IntelliSense and snippets

## Example

```u
extern "C" {
    fn printf(format: ptr, ...) -> i32;
}

fn main() {
    let message = "Hello, U Language!";
    unsafe {
        printf("%s\n", message);
    }
}
```

## License

MIT License — Copyright (c) 2025 Webcien and U contributors
