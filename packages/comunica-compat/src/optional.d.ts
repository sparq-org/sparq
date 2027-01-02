/** Packages that are only used if they are installed. */
declare module 'rdf-parse' {
  import type * as RDF from '@rdfjs/types';

  export const rdfParser: {
    parse(stream: NodeJS.ReadableStream, options: { contentType: string; baseIRI?: string }): RDF.Stream & NodeJS.ReadableStream;
  };
}

declare module 'shaclc-write' {
  import type * as RDF from '@rdfjs/types';

  export function write(
    quads: RDF.Quad[],
    options?: { errorOnUnused?: boolean; extendedSyntax?: boolean; prefixes?: Record<string, string> },
  ): Promise<{ text?: string }>;
}
