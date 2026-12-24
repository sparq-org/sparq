// The dataset the Overview and Browse specs count by hand. Small enough to check by reading:
//
//   default graph   Dog: rex, fido · Cat: tom · Animal: generic · Person: ann, bea
//                   City: york, leeds   →  5 classes, 8 typed resources
//   graph ex:shelter   Dog: zed, and rex again (a repeat the merged view must count once)

export const EX = "http://example.org/";

export const EXPLORE_PREFIXES = `PREFIX ex: <${EX}>
PREFIX rdfs: <http://www.w3.org/2000/01/rdf-schema#>
PREFIX wgs: <http://www.w3.org/2003/01/geo/wgs84_pos#>
PREFIX geo: <http://www.opengis.net/ont/geosparql#>`;

export const EXPLORE_QUADS = `
  ex:Dog rdfs:subClassOf ex:Animal .
  ex:Cat rdfs:subClassOf ex:Animal .
  ex:owns rdfs:domain ex:Person ; rdfs:range ex:Animal .
  ex:rex a ex:Dog ; rdfs:label "Rex" .
  ex:fido a ex:Dog ; rdfs:label "Fido" .
  ex:tom a ex:Cat ; rdfs:label "Mouser" .
  ex:generic a ex:Animal .
  ex:ann a ex:Person ; rdfs:label "Ann"@en ; ex:owns ex:rex, ex:tom ; ex:livesIn ex:york ;
    ex:address [ ex:street "1 High Street" ; ex:town ex:york ] .
  ex:bea a ex:Person ; rdfs:label "Bea" ; ex:owns ex:fido .
  ex:york a ex:City ; rdfs:label "York" ; wgs:lat 53.96 ; wgs:long -1.08 .
  ex:leeds a ex:City ; rdfs:label "Leeds" ;
    geo:hasGeometry [ geo:asWKT "POINT(-1.55 53.80)"^^geo:wktLiteral ] .
  GRAPH ex:shelter { ex:zed a ex:Dog ; rdfs:label "Zed" . ex:rex a ex:Dog . }
`;
