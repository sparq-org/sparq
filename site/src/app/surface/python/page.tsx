import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";
import type { Metadata } from "next";
import { Code2 } from "lucide-react";

import { PythonNotebook } from "@/components/python-notebook";
import { SurfaceContent } from "@/components/surface-content";
import { withBasePath } from "@/lib/base-path";
import { readNotebook } from "@/lib/notebook";
import type { Manifest } from "@/lib/python-session";

export const metadata: Metadata = {
  title: "Python",
  description:
    "A notebook with sparq for Python that runs in your browser: load RDF, query it with SPARQL, and use the rows in Python.",
};

const REPO = "https://github.com/sparq-org/sparq";
const site = process.cwd();
const example = join(site, "..", "crates", "sparq-py", "examples", "rivers.ipynb");
const built = join(site, "public", "python", "manifest.json");

export default function PythonPage() {
  const manifest = existsSync(built) ? (JSON.parse(readFileSync(built, "utf8")) as Manifest) : null;
  return (
    <SurfaceContent
      icon={Code2}
      title="Python"
      statement="RDF and SPARQL in Python with import sparq, here in a notebook that runs in your browser."
      tier="live"
      runsNote={
        <>
          The page runs sparq&apos;s Python package in{" "}
          <a className="text-primary underline underline-offset-4" href="https://pyodide.org/">Pyodide</a>, Python
          compiled to WebAssembly (<a className="text-primary underline underline-offset-4" href="https://github.com/pyodide/pyodide">source</a>, MPL 2.0).
          Nothing is sent to a server, unless a cell asks an endpoint.
        </>
      }
      caveat={
        <>
          <p>
            The notebook has Python&apos;s standard library and sparq, no other packages, and of IPython&apos;s magics only
            sparq&apos;s own. Saving a graph to a directory needs Python on your computer.
          </p>
          {manifest && (
            <p>
              For all of Jupyter in a browser, install the same package in{" "}
              <a className="text-primary underline underline-offset-4" href="https://jupyterlite.readthedocs.io/">JupyterLite</a>:{" "}
              <code className="break-all font-mono text-foreground">
                %pip install https://sparq.jeswr.org/python/{manifest.wheel}
              </code>
            </p>
          )}
        </>
      }
      caveatLabel="What is different from Jupyter"
      readmeHref={`${REPO}/tree/main/crates/sparq-py`}
      skillHref={`${REPO}/blob/main/skills/python/SKILL.md`}
      links={[{ href: withBasePath("/download/"), label: "Install sparq", external: true }]}
    >
      <PythonNotebook example={readNotebook(readFileSync(example, "utf8"))} manifest={manifest} />
    </SurfaceContent>
  );
}
