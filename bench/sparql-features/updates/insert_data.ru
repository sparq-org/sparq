# INSERT DATA into the default graph and a named graph
PREFIX ex: <http://ex/>
INSERT DATA { ex:new ex:name "new" ; ex:age 30 . GRAPH ex:g1 { ex:new ex:follows ex:n1 } }
