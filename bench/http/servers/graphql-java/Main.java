//> using dep com.graphql-java:graphql-java:26.2
//> using dep com.graphql-java:java-dataloader:6.0.0
//> using dep com.fasterxml.jackson.core:jackson-databind:2.23.0

import com.fasterxml.jackson.databind.JsonNode;
import com.fasterxml.jackson.databind.ObjectMapper;
import com.sun.net.httpserver.HttpServer;
import graphql.ExecutionInput;
import graphql.GraphQL;
import graphql.execution.AsyncExecutionStrategy;
import graphql.execution.preparsed.PreparsedDocumentEntry;
import graphql.execution.preparsed.PreparsedDocumentProvider;
import graphql.schema.idl.RuntimeWiring;
import graphql.schema.idl.SchemaGenerator;
import graphql.schema.idl.SchemaParser;
import org.dataloader.DataLoader;
import org.dataloader.DataLoaderFactory;
import org.dataloader.DataLoaderRegistry;

import java.net.InetSocketAddress;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;
import java.util.concurrent.atomic.AtomicInteger;

import static java.nio.charset.StandardCharsets.UTF_8;

public final class Main {
    private static final ObjectMapper JSON = new ObjectMapper();
    private static final int CAPACITY = 1024;

    private static String text(JsonNode input, String name) {
        var value = input.get(name);
        if (value == null || !value.isTextual() || value.textValue().isEmpty()) {
            throw new IllegalArgumentException("invalid " + name);
        }
        return value.textValue();
    }

    private static int integer(JsonNode input, String name, int min, int max) {
        var value = input.get(name);
        if (value == null || !value.isIntegralNumber() || !value.canConvertToInt()
                || value.intValue() < min || value.intValue() > max) {
            throw new IllegalArgumentException("invalid " + name);
        }
        return value.intValue();
    }

    private static final class Fixture {
        final List<Integer> users = new ArrayList<>();
        final List<List<Integer>> posts = new ArrayList<>();
        final List<String> titles = new ArrayList<>();
        final AtomicInteger loads = new AtomicInteger();
        final AtomicInteger postKeys = new AtomicInteger();
        final AtomicInteger titleKeys = new AtomicInteger();

        Fixture(JsonNode input) {
            if (!input.isObject()) throw new IllegalArgumentException("request must be an object");
            int rows = integer(input, "rows", 1, 1000);
            int unique = integer(input, "unique_keys", 1, rows);
            int length = integer(input, "string_bytes", 16, 4096);
            text(input, "operation");
            text(input, "query");
            if (input.has("delay_index")) integer(input, "delay_index", 0, Integer.MAX_VALUE);
            int[] pattern = text(input, "pattern").codePoints().toArray();
            var suffix = new StringBuilder();
            for (int i = 0; i < length - 8; i++) suffix.appendCodePoint(pattern[i % pattern.length]);
            for (int i = 0; i < rows; i++) users.add(i % unique);
            for (int i = 0; i < unique; i++) {
                posts.add(List.of(i, (i + 1) % unique, i));
                titles.add(String.format("%08x", i) + suffix);
            }
        }

        DataLoaderRegistry loaders(ExecutorService compute) {
            DataLoader<Integer, List<Integer>> postLoader = DataLoaderFactory.newDataLoader(keys -> {
                loads.incrementAndGet();
                postKeys.addAndGet(keys.size());
                // Queue each source batch asynchronously on the bounded compute pool.
                return CompletableFuture.supplyAsync(() -> keys.stream().map(posts::get).toList(), compute);
            });
            DataLoader<Integer, String> titleLoader = DataLoaderFactory.newDataLoader(keys -> {
                loads.incrementAndGet();
                titleKeys.addAndGet(keys.size());
                return CompletableFuture.supplyAsync(() -> keys.stream().map(titles::get).toList(), compute);
            });
            return new DataLoaderRegistry().register("posts", postLoader).register("titles", titleLoader);
        }

        Map<String, Integer> stats() {
            return Map.of("post_delay_ms", 0, "title_delay_ms", 0, "loads", loads.get(),
                    "post_keys", postKeys.get(), "title_keys", titleKeys.get());
        }
    }

    private static GraphQL engine(boolean prepared) throws Exception {
        var wiring = RuntimeWiring.newRuntimeWiring()
                .type("Query", type -> type.dataFetcher("users", env -> env.getGraphQlContext().<Fixture>get("fixture").users))
                .type("User", type -> type
                        .dataFetcher("id", env -> env.<Integer>getSource().toString())
                        .dataFetcher("posts", env -> {
                            DataLoader<Integer, List<Integer>> loader = env.getDataLoader("posts");
                            int first = Math.max(0, env.<Integer>getArgument("first"));
                            return loader.load(env.getSource()).thenApply(posts -> posts.subList(0, Math.min(first, posts.size())));
                        }))
                .type("Post", type -> type
                        .dataFetcher("id", env -> env.<Integer>getSource().toString())
                        .dataFetcher("score", env -> env.<Integer>getSource() % 100)
                        .dataFetcher("active", env -> env.<Integer>getSource() % 2 == 0)
                        .dataFetcher("title", env -> env.<Integer, String>getDataLoader("titles").load(env.getSource()))
                        .dataFetcher("subtitle", env -> env.<Integer, String>getDataLoader("titles").load(env.getSource())))
                .build();
        var schema = new SchemaParser().parse(new String(Main.class.getResourceAsStream("/schema.graphql").readAllBytes(), UTF_8));
        var builder = GraphQL.newGraphQL(new SchemaGenerator().makeExecutableSchema(schema, wiring))
                .queryExecutionStrategy(new AsyncExecutionStrategy());
        if (prepared) {
            // Only parse/validation results are shared. Variables, rows, results and
            // DataLoader futures remain local to each execution, including on hits.
            var documents = new LinkedHashMap<String, PreparsedDocumentEntry>();
            PreparsedDocumentProvider provider = (input, parseAndValidate) -> {
                PreparsedDocumentEntry entry;
                synchronized (documents) { entry = documents.get(input.getQuery()); }
                if (entry == null) {
                    entry = parseAndValidate.apply(input);
                    synchronized (documents) {
                        if (!documents.containsKey(input.getQuery()) && documents.size() == CAPACITY) {
                            documents.remove(documents.keySet().iterator().next());
                        }
                        documents.put(input.getQuery(), entry);
                    }
                }
                return CompletableFuture.completedFuture(entry);
            };
            builder.preparsedDocumentProvider(provider);
        }
        return builder.build();
    }

    private static Map<String, Object> benchmarkInfo(String cache) {
        var info = new LinkedHashMap<String, Object>();
        info.put("engine", "graphql-java");
        info.put("runtime", System.getProperty("java.runtime.version"));
        info.put("packages", Map.of("graphql-java", "26.2", "java-dataloader", "6.0.0", "jackson-databind", "2.23.0"));
        info.put("document_cache", cache);
        info.put("preparation", cache.equals("prepared") ? "preparsed-document-provider" : "parse-validate-per-request");
        info.put("cache_capacity", cache.equals("prepared") ? CAPACITY : 0);
        info.put("loader", "java-dataloader-request-local");
        info.put("source_wait", "compute-executor-queue-per-batch");
        info.put("http_adapter", "JDK-HttpServer-virtual-threads");
        info.put("query_execution", "AsyncExecutionStrategy-default-dispatch");
        info.put("execution_threads", Runtime.getRuntime().availableProcessors());
        info.put("fixture", "fresh-per-request");
        info.put("response_cache", false);
        return info;
    }

    public static void main(String[] args) throws Exception {
        String cache = System.getenv().getOrDefault("BENCH_DOCUMENT_CACHE", "none");
        if (!cache.equals("none") && !cache.equals("prepared")) throw new IllegalArgumentException("invalid document cache");
        if (List.of(args).contains("--benchmark-info")) {
            System.out.println(JSON.writeValueAsString(benchmarkInfo(cache)));
            return;
        }
        var graphQL = engine(cache.equals("prepared"));
        var compute = Executors.newFixedThreadPool(Runtime.getRuntime().availableProcessors());
        var handlers = Executors.newVirtualThreadPerTaskExecutor();
        var address = System.getenv().getOrDefault("GQLIFT_ADDR", "127.0.0.1:3000").split(":");
        var server = HttpServer.create(new InetSocketAddress(address[0], Integer.parseInt(address[1])), 0);
        server.setExecutor(handlers);
        server.createContext("/execute", exchange -> {
            int status = 200;
            Object response;
            try {
                if (!exchange.getRequestMethod().equals("POST") || !exchange.getRequestURI().getPath().equals("/execute")) {
                    throw new IllegalArgumentException("expected POST /execute");
                }
                byte[] bytes = exchange.getRequestBody().readNBytes(2 * 1024 * 1024 + 1);
                if (bytes.length > 2 * 1024 * 1024) throw new IllegalArgumentException("request too large");
                var input = JSON.readTree(bytes);
                var state = new Fixture(input);
                var execution = ExecutionInput.newExecutionInput().query(text(input, "query"))
                        .graphQLContext(Map.of("fixture", state)).dataLoaderRegistry(state.loaders(compute));
                if (input.hasNonNull("variables")) {
                    if (!input.get("variables").isObject()) throw new IllegalArgumentException("invalid variables");
                    execution.variables(JSON.convertValue(input.get("variables"), new com.fasterxml.jackson.core.type.TypeReference<Map<String, Object>>() {}));
                }
                if (input.hasNonNull("operationName")) execution.operationName(text(input, "operationName"));
                var result = CompletableFuture.supplyAsync(() -> graphQL.executeAsync(execution.build()), compute)
                        .thenCompose(future -> future).get();
                if (!result.getErrors().isEmpty()) status = 400;
                var body = new LinkedHashMap<>(result.toSpecification());
                body.put("extensions", state.stats());
                response = body;
            } catch (Exception error) {
                status = 400;
                response = Map.of("errors", List.of(Map.of("message", String.valueOf(error.getMessage()))));
            }
            byte[] bytes = JSON.writeValueAsBytes(response);
            exchange.getResponseHeaders().set("Content-Type", "application/json");
            exchange.sendResponseHeaders(status, bytes.length);
            try (var output = exchange.getResponseBody()) { output.write(bytes); }
            finally { exchange.close(); }
        });
        Runtime.getRuntime().addShutdownHook(new Thread(() -> {
            server.stop(0);
            handlers.shutdownNow();
            compute.shutdownNow();
        }));
        server.start();
    }
}
