# USING: the pattern reads two graphs
PREFIX ex: <http://ex/>
INSERT { ?s ex:known true } USING ex:g1 USING NAMED ex:g2 WHERE { ?s ex:follows ?o . GRAPH ex:g2 { ?t ex:follows ?o } }
