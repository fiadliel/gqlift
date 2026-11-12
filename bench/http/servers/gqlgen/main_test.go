package main

import (
	"bytes"
	"encoding/json"
	"net/http/httptest"
	"os"
	"reflect"
	"testing"
	"time"
)

func TestHTTPExecution(t *testing.T) {
	raw, err := os.ReadFile("../../workloads/users-posts-small.json")
	if err != nil {
		t.Fatal(err)
	}
	var workload struct {
		Request  map[string]any
		Expected map[string]any
	}
	if err := json.Unmarshal(raw, &workload); err != nil {
		t.Fatal(err)
	}
	for _, cache := range []string{"none", "prepared"} {
		t.Run(cache, func(t *testing.T) {
			handler := newHandler(cache, time.Millisecond)
			send := func(body map[string]any) (int, map[string]any) {
				t.Helper()
				raw, _ := json.Marshal(body)
				response := httptest.NewRecorder()
				handler.ServeHTTP(response, httptest.NewRequest("POST", "/execute", bytes.NewReader(raw)))
				var actual map[string]any
				if err := json.Unmarshal(response.Body.Bytes(), &actual); err != nil {
					t.Fatal(err)
				}
				return response.Code, actual
			}
			for i := 0; i < 4; i++ {
				status, actual := send(workload.Request)
				if status != 200 || !reflect.DeepEqual(actual, workload.Expected) {
					t.Fatalf("status=%d response=%v", status, actual)
				}
			}
			changed := make(map[string]any)
			for key, value := range workload.Request {
				changed[key] = value
			}
			changed["pattern"] = "z"
			_, actual := send(changed)
			people := actual["data"].(map[string]any)["people"].([]any)
			post := people[0].(map[string]any)["entries"].([]any)[0].(map[string]any)
			if post["title"] != "00000000zzzzzzzz" {
				t.Fatalf("stale fixture: %v", post)
			}
			changed["query"] = "query Limited($first: Int!) { users { posts(first: $first) { id } } }"
			changed["variables"] = map[string]any{"first": 1}
			status, actual := send(changed)
			if status != 200 {
				t.Fatal(actual)
			}
			if actual["extensions"].(map[string]any)["title_keys"] != float64(0) {
				t.Fatal(actual)
			}
			changed["variables"] = map[string]any{"first": "bad"}
			if status, _ := send(changed); status != 400 {
				t.Fatal("accepted invalid cached-query variables")
			}
			changed["query"] = "{ users { missing } }"
			if status, _ := send(changed); status != 400 {
				t.Fatal("accepted invalid field")
			}
			changed["rows"] = 0
			if status, _ := send(changed); status != 400 {
				t.Fatal("accepted invalid fixture")
			}
		})
	}
}
