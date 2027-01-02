// Extra common floor over tracked files. Package-specific lint jobs still run.
const { ESLint } = require("eslint");
const js = require("@eslint/js");
const globals = require("globals");
const ts = require("@typescript-eslint/eslint-plugin");
const parser = require("@typescript-eslint/parser");
const fs = require("node:fs");

async function main(paths) {
  const lint = new ESLint({
    overrideConfigFile: true,
    ignore: false,
    // Local directives can refer to plugins only the package config loads.
    allowInlineConfig: false,
    overrideConfig: [
      {
        files: ["**/*.{js,mjs,cjs,jsx,ts,mts,cts,tsx}"],
        languageOptions: {
          globals: { ...globals.browser, ...globals.node, ...globals.worker },
          parserOptions: { ecmaFeatures: { jsx: true } },
        },
        rules: js.configs.recommended.rules,
      },
      {
        files: ["**/*.{ts,mts,cts,tsx}"],
        languageOptions: { parser },
        plugins: { "@typescript-eslint": ts },
        rules: {
          ...ts.configs["eslint-recommended"].overrides[0].rules,
          ...ts.configs.recommended.rules,
        },
      },
    ],
  });
  for (const filePath of paths) {
    const [result] = await lint.lintText(fs.readFileSync(filePath, "utf8"), { filePath });
    for (const message of result.messages) {
      if (message.fatal || !message.ruleId || message.message.startsWith("Definition for rule")) {
        throw new Error(`${filePath}:${message.line}: ${message.message}`);
      }
      console.log(JSON.stringify([filePath, message.ruleId, message.line,
        message.column, message.message]));
    }
  }
}

main(JSON.parse(fs.readFileSync(0, "utf8"))).catch(error => {
  console.error(error);
  process.exitCode = 1;
});
