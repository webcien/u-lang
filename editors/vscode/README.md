# U Language for Visual Studio Code

Official Visual Studio Code extension for U Language.

## Features

- **Syntax Highlighting** — Full syntax highlighting for U Language
- **Language Server** — IntelliSense, code completion, hover, and real compiler diagnostics
- **Go to Definition & Document Symbols** — Navigate functions, structs, traits, and actors
- **Formatting** — Operator- and comment-safe formatting via `u-lsp`
- **Snippets** — Common constructs (`main`, `fn`, `actor`, `if`, `for`, …)
- **Build / Run / Check commands** — Compile and run directly from the editor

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
code --install-extension u-language-0.2.0.vsix
```

## Requirements

- U Language compiler (`ul`) installed and in PATH
- U Language Server (`u-lsp`) installed and in PATH

## Configuration

You can configure the extension in VS Code settings:

```json
{
  "u.lsp.path": "/path/to/u-lsp",
  "u.compiler.path": "/path/to/ul"
}
```

## Commands

Open the Command Palette (Ctrl+Shift+P) and run:

- **U: Build** — Compile the current file
- **U: Run** — Compile and run the current file
- **U: Check** — Type-check without producing output

## Usage

1. Create a new file with `.ul` extension
2. Start typing U code
3. Enjoy syntax highlighting, IntelliSense and snippets

## Example

```u
fn main() {
    let message = "Hello, U Language!";
    unsafe {
        printf("%s\n", message);
    }
    return 0;
}

extern "C" {
    fn printf(format: ptr, ...);
}
```

## License

MIT License — Copyright (c) 2025 Webcien and U contributors
