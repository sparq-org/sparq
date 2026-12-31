// Run with java -cp "$JENA_HOME/lib/*" JenaOracle.java. Gson ships with Jena.
import com.google.gson.JsonArray;
import com.google.gson.JsonObject;
import com.google.gson.JsonParser;
import java.io.BufferedReader;
import java.io.InputStreamReader;
import java.io.PrintWriter;
import java.nio.charset.StandardCharsets;
import org.apache.jena.graph.Node;
import org.apache.jena.query.ARQ;
import org.apache.jena.query.Dataset;
import org.apache.jena.query.DatasetFactory;
import org.apache.jena.query.Query;
import org.apache.jena.query.QueryExecution;
import org.apache.jena.query.QueryFactory;
import org.apache.jena.query.QueryParseException;
import org.apache.jena.query.ResultSet;
import org.apache.jena.query.Syntax;
import org.apache.jena.riot.Lang;
import org.apache.jena.riot.RDFParser;
import org.apache.jena.sys.JenaSystem;

public class JenaOracle {
    // Use SPARQL Results JSON cells for both solution bindings and graph triples.
    static JsonObject term(Node node) {
        var cell = new JsonObject();
        if (node.isURI()) {
            cell.addProperty("type", "uri");
            cell.addProperty("value", node.getURI());
        } else if (node.isBlank()) {
            cell.addProperty("type", "bnode");
            cell.addProperty("value", node.getBlankNodeLabel());
        } else if (node.isLiteral()) {
            cell.addProperty("type", "literal");
            cell.addProperty("value", node.getLiteralLexicalForm());
            if (!node.getLiteralLanguage().isEmpty()) {
                cell.addProperty("xml:lang", node.getLiteralLanguage());
            } else {
                cell.addProperty("datatype", node.getLiteralDatatypeURI());
            }
        } else {
            throw new IllegalArgumentException("unexpected node kind " + node.getClass());
        }
        return cell;
    }

    static JsonObject solutions(ResultSet result) {
        var vars = new JsonArray();
        result.getResultVars().forEach(vars::add);
        var rows = new JsonArray();
        while (result.hasNext()) {
            var binding = result.nextBinding();
            var row = new JsonObject();
            binding.forEach((v, n) -> row.add(v.getVarName(), term(n)));
            rows.add(row);
        }
        var head = new JsonObject();
        head.add("vars", vars);
        var results = new JsonObject();
        results.add("bindings", rows);
        var answer = new JsonObject();
        answer.add("head", head);
        answer.add("results", results);
        return answer;
    }

    static void evaluate(JsonObject request, JsonObject reply) {
        Query query = QueryFactory.create(request.get("query").getAsString(), Syntax.syntaxSPARQL_11);
        // Dataset state (including the named graph catalogue) belongs to one case.
        Dataset data = DatasetFactory.create();
        try {
            var named = request.get("named");
            var model = named == null || named.isJsonNull()
                ? data.getDefaultModel() : data.getNamedModel(named.getAsString());
            RDFParser.fromString(request.get("data").getAsString(), Lang.TURTLE).parse(model);
            try (var exec = QueryExecution.create(query, data)) {
                if (query.isSelectType()) {
                    reply.add("solutions", solutions(exec.execSelect()));
                } else if (query.isAskType()) {
                    reply.addProperty("boolean", exec.execAsk());
                } else if (query.isConstructType() || query.isDescribeType()) {
                    var graph = query.isConstructType() ? exec.execConstruct() : exec.execDescribe();
                    var triples = new JsonArray();
                    graph.getGraph().find().forEachRemaining(t -> {
                        var triple = new JsonArray();
                        triple.add(term(t.getSubject()));
                        triple.add(term(t.getPredicate()));
                        triple.add(term(t.getObject()));
                        triples.add(triple);
                    });
                    reply.add("graph", triples);
                } else {
                    reply.addProperty("unsupported", "unsupported query form");
                }
            }
        } finally {
            data.close();
        }
    }

    public static void main(String[] args) throws Exception {
        var in = new BufferedReader(new InputStreamReader(System.in, StandardCharsets.UTF_8));
        var out = new PrintWriter(System.out, true, StandardCharsets.UTF_8);
        System.setOut(System.err); // Keep ARQ diagnostics out of the reply stream.
        JenaSystem.init();
        ARQ.setStrictMode(); // Test SPARQL 1.1 without ARQ's extended operator mappings.
        for (String line; (line = in.readLine()) != null; ) {
            var request = JsonParser.parseString(line).getAsJsonObject();
            var reply = new JsonObject();
            reply.add("id", request.get("id"));
            try {
                evaluate(request, reply);
            } catch (QueryParseException e) {
                reply.addProperty("unsupported", e.toString());
            } catch (RuntimeException e) {
                reply.addProperty("failed", e.toString());
            }
            out.println(reply);
            if (out.checkError()) break;
        }
    }
}
