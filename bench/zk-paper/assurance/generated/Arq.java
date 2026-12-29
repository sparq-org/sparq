import java.io.*;
import java.nio.charset.StandardCharsets;
import java.util.Base64;
import org.apache.jena.query.*;
import org.apache.jena.rdf.model.*;
import org.apache.jena.riot.*;

// One fresh default graph per request. Query text and N-Triples are Base64.
class Arq {
    public static void main(String[] args) throws Exception {
        var in = new BufferedReader(new InputStreamReader(System.in, StandardCharsets.UTF_8));
        String line;
        while ((line = in.readLine()) != null) {
            String[] fields = line.split(" ", -1);
            var query = QueryFactory.create(new String(Base64.getDecoder().decode(fields[0]), StandardCharsets.UTF_8));
            var graph = ModelFactory.createDefaultModel();
            RDFDataMgr.read(graph, new ByteArrayInputStream(Base64.getDecoder().decode(fields[1])), Lang.NTRIPLES);
            try (var qe = QueryExecutionFactory.create(query, graph)) {
                var out = new ByteArrayOutputStream();
                if (query.isAskType()) ResultSetFormatter.outputAsJSON(out, qe.execAsk());
                else ResultSetFormatter.outputAsJSON(out, qe.execSelect());
                System.out.println(Base64.getEncoder().encodeToString(out.toByteArray()));
            }
            graph.close();
        }
    }
}
