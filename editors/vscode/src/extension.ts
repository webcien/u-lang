// extension.ts — U Language VS Code Extension
// MIT License — Copyright (c) 2025 Webcien and U contributors

import * as path from 'path';
import * as fs from 'fs';
import { spawn } from 'child_process';
import {
  workspace,
  window,
  commands,
  debug,
  CancellationToken,
  DebugAdapterDescriptor,
  DebugAdapterDescriptorFactory,
  DebugAdapterExecutable,
  DebugConfiguration,
  DebugConfigurationProvider,
  DebugSession,
  ExtensionContext,
  OutputChannel,
  ProviderResult,
  Terminal,
  WorkspaceFolder,
} from 'vscode';
import {
  LanguageClient,
  LanguageClientOptions,
  ServerOptions,
  TransportKind,
} from 'vscode-languageclient/node';

let client: LanguageClient | undefined;
let output: OutputChannel;
let terminal: Terminal | undefined;

export function activate(context: ExtensionContext) {
  output = window.createOutputChannel('U Language');
  output.appendLine('U Language extension is now active');

  startLanguageServer(context);

  context.subscriptions.push(
    window.onDidCloseTerminal((closed) => {
      if (closed === terminal) {
        terminal = undefined;
      }
    }),
    commands.registerCommand('u.build', () => runCompiler('build')),
    commands.registerCommand('u.run', () => runCompiler('run')),
    commands.registerCommand('u.check', () => runCompiler('check')),
    commands.registerCommand('u.testFile', () => runCompiler('test')),
    commands.registerCommand('u.lintFile', () => runCompiler('lint')),
    debug.registerDebugAdapterDescriptorFactory(
      'u',
      new UDebugAdapterDescriptorFactory(),
    ),
    debug.registerDebugConfigurationProvider(
      'u',
      new UDebugConfigurationProvider(),
    ),
    output,
  );
}

class UDebugAdapterDescriptorFactory implements DebugAdapterDescriptorFactory {
  createDebugAdapterDescriptor(
    session: DebugSession,
  ): ProviderResult<DebugAdapterDescriptor> {
    const config = workspace.getConfiguration('u', session.workspaceFolder?.uri);
    const dapPath = resolveExecutablePath(
      config.get<string>('dap.path') || 'u-dap',
      'u-dap',
      session.workspaceFolder?.uri.fsPath,
    );
    output.appendLine(`Starting U Debug Adapter: ${dapPath}`);
    return new DebugAdapterExecutable(dapPath, []);
  }
}

class UDebugConfigurationProvider implements DebugConfigurationProvider {
  provideDebugConfigurations(
    _folder: WorkspaceFolder | undefined,
    _token?: CancellationToken,
  ): ProviderResult<DebugConfiguration[]> {
    return [
      {
        type: 'u',
        request: 'launch',
        name: 'Debug U Program',
        program: '${file}',
        cwd: '${workspaceFolder}',
        stopOnEntry: false,
      },
    ];
  }

  resolveDebugConfiguration(
    folder: WorkspaceFolder | undefined,
    config: DebugConfiguration,
    _token?: CancellationToken,
  ): ProviderResult<DebugConfiguration> {
    if (!config.type && !config.request && !config.name) {
      const editor = window.activeTextEditor;
      if (editor && editor.document.languageId === 'u') {
        if (editor.document.isUntitled) {
          window.showErrorMessage('Save the U (.ul) file before debugging.');
          return undefined;
        }
        config.type = 'u';
        config.name = 'Debug U Program';
        config.request = 'launch';
        config.program = '${file}';
        config.cwd = folder
          ? '${workspaceFolder}'
          : path.dirname(editor.document.fileName);
        config.stopOnEntry = false;
      }
    }

    if (!config.program) {
      return window
        .showInformationMessage('Cannot find a U (.ul) program to debug.')
        .then(() => undefined);
    }

    if (!config.cwd) {
      const activeFile = window.activeTextEditor?.document.fileName;
      config.cwd = folder
        ? '${workspaceFolder}'
        : activeFile
          ? path.dirname(activeFile)
          : undefined;
    }

    return config;
  }
}

function startLanguageServer(context: ExtensionContext) {
  const config = workspace.getConfiguration('u');
  const serverPath = resolveExecutablePath(
    config.get<string>('lsp.path') || 'u-lsp',
    'u-lsp',
  );

  const serverOptions: ServerOptions = {
    run: { command: serverPath, transport: TransportKind.stdio },
    debug: { command: serverPath, transport: TransportKind.stdio },
  };

  const clientOptions: LanguageClientOptions = {
    documentSelector: [{ scheme: 'file', language: 'u' }],
    synchronize: {
      fileEvents: workspace.createFileSystemWatcher('**/*.ul'),
    },
    outputChannel: output,
  };

  client = new LanguageClient(
    'uLanguageServer',
    'U Language Server',
    serverOptions,
    clientOptions,
  );

  client.start().catch((err) => {
    output.appendLine(`Failed to start U Language Server: ${err}`);
    window.showWarningMessage(
      `U Language Server could not start (${serverPath}). Set "u.lsp.path" in settings.`,
    );
  });

  context.subscriptions.push(client);
}

/**
 * Resolve a U Language tool executable (e.g. u-lsp, u-dap):
 *  1. Absolute or workspace-relative configured path (if it exists).
 *  2. Bundled executable next to the extension.
 *  3. Bare command on PATH.
 */
function resolveExecutablePath(
  configured: string,
  bundledName: string,
  workspaceRoot?: string,
): string {
  if (path.isAbsolute(configured) && fs.existsSync(configured)) {
    return configured;
  }
  const wsFolder =
    workspaceRoot ?? workspace.workspaceFolders?.[0]?.uri.fsPath;
  if (wsFolder && (configured.includes(path.sep) || configured.includes('/'))) {
    const resolved = path.resolve(wsFolder, configured);
    if (fs.existsSync(resolved)) {
      return resolved;
    }
  }
  const bundled = path.join(__dirname, '..', 'bin', exeName(bundledName));
  if (fs.existsSync(bundled)) {
    return bundled;
  }
  return configured;
}

function exeName(base: string): string {
  return process.platform === 'win32' ? `${base}.exe` : base;
}

function quoteForShell(arg: string): string {
  if (process.platform === 'win32') {
    return `'${arg.replace(/'/g, "''")}'`;
  }
  return `'${arg.replace(/'/g, "'\\''")}'`;
}

async function runCompiler(
  action: 'build' | 'run' | 'check' | 'test' | 'lint',
) {
  const editor = window.activeTextEditor;
  if (!editor || editor.document.languageId !== 'u') {
    window.showErrorMessage('Open a U (.ul) file first.');
    return;
  }

  if (editor.document.isDirty || editor.document.isUntitled) {
    const saved = await editor.document.save();
    if (!saved) {
      return;
    }
  }

  const file = editor.document.fileName;
  const config = workspace.getConfiguration('u');
  const compiler = config.get<string>('compiler.path') || 'ul';
  const args = [action, file];

  if (action === 'run') {
    if (!terminal) {
      terminal = window.createTerminal('U');
    }
    terminal.show(true);
    const prefix = process.platform === 'win32' ? '& ' : '';
    const cmdLine = `${prefix}${quoteForShell(compiler)} ${args.map(quoteForShell).join(' ')}`;
    terminal.sendText(cmdLine);
    return;
  }

  output.show(true);
  output.appendLine(`$ ${compiler} ${args.join(' ')}`);
  const child = spawn(compiler, args, { cwd: path.dirname(file) });
  child.stdout.on('data', (d) => output.append(d.toString()));
  child.stderr.on('data', (d) => output.append(d.toString()));
  child.on('error', (err) =>
    output.appendLine(`Compiler error: ${err.message}`),
  );
  child.on('close', (code) => {
    output.appendLine(`Exited with code ${code ?? 1}`);
  });
}

export function deactivate(): Thenable<void> | undefined {
  if (!client) {
    return undefined;
  }
  return client.stop();
}
