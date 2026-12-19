# Sentinel for VS Code

Syntax highlighting for `.sen` files: keywords, types, strings, numbers, comments and operators. Permission key types (`Warden`, `File`, `Net`, `Clock`, `Random`) get their own scope (`storage.modifier.key.sentinel`) so they stand out from ordinary types. Also sets `#` as the line comment, bracket pairs, and indenting after a line ending in `:`. There is no language server, so errors still come from `sentinel run`.

## Install locally

From the repo root, either link the folder into your extensions directory and restart VS Code:

```bash
ln -s "$(pwd)/editors/vscode" ~/.vscode/extensions/sentinel-lang
```

Or package it as a `.vsix` and install that (needs `vsce` from npm):

```bash
cd editors/vscode
npx @vscode/vsce package
code --install-extension sentinel-lang-0.1.0.vsix
```
