// A real HTTP target using gqlgen's ordinary parsing, validation, and executor.
package main

import (
	"encoding/json"
	"fmt"
	"io"
	"log"
	"net/http"
	"os"
	"runtime"
	"runtime/debug"
	"strconv"
	"time"

	"github.com/99designs/gqlgen/graphql"
	"github.com/99designs/gqlgen/graphql/executor"
	"github.com/99designs/gqlgen/graphql/handler/lru"
	"github.com/vektah/gqlparser/v2/ast"
	"gqlift.local/bench/gqlgen/graph"
)

type Request struct {
	Operation     string         `json:"operation"`
	Query         string         `json:"query"`
	OperationName string         `json:"operationName"`
	Variables     map[string]any `json:"variables"`
	Rows          int            `json:"rows"`
	StringBytes   int            `json:"string_bytes"`
	UniqueKeys    int            `json:"unique_keys"`
	Pattern       string         `json:"pattern"`
	DelayIndex    *uint64        `json:"delay_index"`
}

func (r *Request) valid() bool {
	return r.Operation != "" && r.Query != "" && r.Pattern != "" && r.Rows >= 1 && r.Rows <= 1000 &&
		r.UniqueKeys >= 1 && r.UniqueKeys <= r.Rows && r.StringBytes >= 16 && r.StringBytes <= 4096
}

func newHandler(cache string, wait time.Duration) http.Handler {
	exec := executor.New(graph.NewExecutableSchema(graph.Config{Resolvers: &graph.Resolver{}}))
	if cache == "prepared" {
		exec.SetQueryCache(lru.New[*ast.QueryDocument](1024))
	}
	mux := http.NewServeMux()
	mux.HandleFunc("POST /execute", func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("Content-Type", "application/json")
		reject := func(err any) {
			w.WriteHeader(http.StatusBadRequest)
			_ = json.NewEncoder(w).Encode(map[string]any{"errors": []any{map[string]any{"message": fmt.Sprint(err)}}})
		}
		var request Request
		decoder := json.NewDecoder(http.MaxBytesReader(w, r.Body, 2*1024*1024))
		decoder.UseNumber() // Match gqlgen's JSON transport for GraphQL Int variables.
		if err := decoder.Decode(&request); err != nil {
			reject(err)
			return
		}
		if err := decoder.Decode(new(any)); err != io.EOF {
			reject("expected one JSON object")
			return
		}
		if !request.valid() {
			reject("invalid fixture parameters")
			return
		}
		f := graph.NewFixture(request.Rows, request.UniqueKeys, request.StringBytes, request.Pattern, wait)
		ctx := graphql.StartOperationTrace(graph.WithFixture(r.Context(), f))
		now := graphql.Now()
		op, errs := exec.CreateOperationContext(ctx, &graphql.RawParams{
			Query: request.Query, OperationName: request.OperationName, Variables: request.Variables,
			ReadTime: graphql.TraceTiming{Start: now, End: now},
		})
		if len(errs) != 0 {
			w.WriteHeader(400)
			_ = json.NewEncoder(w).Encode(&graphql.Response{Errors: errs})
			return
		}
		if op.Operation.Operation != ast.Query {
			reject("only queries are supported")
			return
		}
		responses, ctx := exec.DispatchOperation(ctx, op)
		response := responses(ctx)
		if response == nil {
			reject("execution cancelled")
			return
		}
		response.Extensions = f.Extensions()
		if len(response.Errors) != 0 {
			w.WriteHeader(400)
		}
		_ = json.NewEncoder(w).Encode(response)
	})
	return mux
}

func main() {
	cache := os.Getenv("BENCH_DOCUMENT_CACHE")
	if cache == "" {
		cache = "prepared"
	}
	if cache != "none" && cache != "prepared" {
		log.Fatal("invalid BENCH_DOCUMENT_CACHE")
	}
	waitUS := 1000
	if value := os.Getenv("BENCH_LOADER_DELAY_US"); value != "" {
		var err error
		waitUS, err = strconv.Atoi(value)
		if err != nil || waitUS < 0 {
			log.Fatal("invalid BENCH_LOADER_DELAY_US")
		}
	}
	if len(os.Args) > 1 && os.Args[1] == "--benchmark-info" {
		packages := map[string]string{}
		if info, ok := debug.ReadBuildInfo(); ok {
			for _, dep := range info.Deps {
				packages[dep.Path] = dep.Version
			}
		}
		_ = json.NewEncoder(os.Stdout).Encode(map[string]any{
			"engine": "gqlgen", "runtime": runtime.Version(), "packages": packages,
			"document_cache": cache, "preparation": "gqlgen-generated-executor",
			"loader": fmt.Sprintf("dataloadgen-%dus", waitUS), "source_wait": "runtime.Gosched-per-batch",
			"loader_delay_us": waitUS,
			"fixture":         "fresh-per-request", "response_cache": false,
		})
		return
	}
	threads := 1
	if value := os.Getenv("GQLIFT_SERVER_THREADS"); value != "" {
		var err error
		threads, err = strconv.Atoi(value)
		if err != nil || threads < 1 {
			log.Fatal("invalid GQLIFT_SERVER_THREADS")
		}
	}
	runtime.GOMAXPROCS(threads)
	address := os.Getenv("GQLIFT_ADDR")
	if address == "" {
		address = "127.0.0.1:3000"
	}
	server := &http.Server{Addr: address, Handler: newHandler(cache, time.Duration(waitUS)*time.Microsecond), ReadHeaderTimeout: 5 * time.Second}
	log.Printf("gqlgen: http://%s/execute (GOMAXPROCS=%d)", address, threads)
	log.Fatal(server.ListenAndServe())
}
