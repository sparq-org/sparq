# WITH, DELETE and INSERT on a named graph
PREFIX ex: <http://ex/>
WITH ex:g3 DELETE { ?s ex:follows ?o } INSERT { ?o ex:followedBy ?s } WHERE { ?s ex:follows ?o }
