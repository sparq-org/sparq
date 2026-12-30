# INSERT with a pattern
PREFIX ex: <http://ex/>
INSERT { GRAPH ex:adults { ?s ex:age ?a } } WHERE { ?s ex:age ?a FILTER(?a > 95) }
