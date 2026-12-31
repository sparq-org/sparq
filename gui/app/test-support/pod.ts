// A small Solid pod for tests: documents and folders at addresses, read through `fetch`.

export interface Resource {
  type?: string;
  body?: string;
  status?: number;
  headers?: Record<string, string>;
  /** Where a redirect leads. */
  moved?: string;
  /** Media types, by name, that the folder's listing gives for its entries. */
  types?: Record<string, string>;
}

const LDP = "http://www.w3.org/ns/ldp#";

/** Serve `resources`. A folder without a body lists what is in `resources` below it. */
export function podServer(resources: Record<string, Resource>) {
  const requests: string[] = [];
  const list = (folder: string, types: Record<string, string>) => {
    const children = Object.keys(resources).filter(
      (url) => url !== folder && url.startsWith(folder) && !url.slice(folder.length, -1).includes("/"),
    );
    return children
      .map((url) => {
        const name = url.slice(folder.length);
        const media = types[name] && ` <${name}> a <http://www.w3.org/ns/iana/media-types/${types[name]}#Resource> .`;
        return `<> <${LDP}contains> <${name}> .${media ?? ""}`;
      })
      .join("\n");
  };
  const fetch = async (input: string | URL | Request, init?: RequestInit): Promise<Response> => {
    init?.signal?.throwIfAborted();
    const url = (input instanceof Request ? input.url : String(input)).replace(/#.*$/, "");
    requests.push(url);
    let at = url;
    let resource = resources[at];
    while (resource?.moved) resource = resources[(at = resource.moved)];
    const { type = "text/turtle", status = 200, headers = {}, types = {} } = resource ?? { status: 404 };
    const body = resource?.body ?? (resource && at.endsWith("/") ? list(at, types) : "");
    const response = new Response(status === 204 ? null : body, {
      status,
      headers: { "content-type": type, ...headers },
    });
    return Object.defineProperty(response, "url", { value: at });
  };
  return { fetch, requests };
}
