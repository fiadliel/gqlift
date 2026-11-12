package graph

import (
	"context"
	"fmt"
	"runtime"
	"strconv"
	"strings"
	"sync/atomic"
	"time"

	"github.com/vikstrous/dataloadgen"
	"gqlift.local/bench/gqlgen/graph/model"
)

// Each request owns fresh rows, loaders, and backend counters.
type Fixture struct {
	Users       []*model.User
	names       []string
	posts       [][]*model.Post
	postLoader  *dataloadgen.Loader[string, []*model.Post]
	titleLoader *dataloadgen.Loader[string, string]
	loads       atomic.Int64
	postKeys    atomic.Int64
	titleKeys   atomic.Int64
}

func NewFixture(rows, unique, length int, pattern string, wait time.Duration) *Fixture {
	f := &Fixture{names: make([]string, unique), posts: make([][]*model.Post, unique)}
	runes := []rune(pattern)
	var suffix strings.Builder
	for i := 0; i < length-8; i++ {
		suffix.WriteRune(runes[i%len(runes)])
	}
	for key := 0; key < unique; key++ {
		f.names[key] = fmt.Sprintf("%08x", key) + suffix.String()
		post := func(k int) *model.Post {
			return &model.Post{ID: strconv.Itoa(k), Score: k % 100, Active: k%2 == 0}
		}
		f.posts[key] = []*model.Post{post(key), post((key + 1) % unique), post(key)}
	}
	for i := 0; i < rows; i++ {
		f.Users = append(f.Users, &model.User{ID: strconv.Itoa(i % unique)})
	}
	f.postLoader = dataloadgen.NewLoader(func(ctx context.Context, keys []string) ([][]*model.Post, []error) {
		f.loads.Add(1)
		f.postKeys.Add(int64(len(keys)))
		runtime.Gosched()
		result := make([][]*model.Post, len(keys))
		for i, key := range keys {
			k, _ := strconv.Atoi(key)
			result[i] = f.posts[k]
		}
		return result, nil
	}, dataloadgen.WithWait(wait))
	f.titleLoader = dataloadgen.NewLoader(func(ctx context.Context, keys []string) ([]string, []error) {
		f.loads.Add(1)
		f.titleKeys.Add(int64(len(keys)))
		runtime.Gosched()
		result := make([]string, len(keys))
		for i, key := range keys {
			k, _ := strconv.Atoi(key)
			result[i] = f.names[k]
		}
		return result, nil
	}, dataloadgen.WithWait(wait))
	return f
}
func (f *Fixture) Extensions() map[string]any {
	return map[string]any{"post_delay_ms": 0, "title_delay_ms": 0,
		"loads": f.loads.Load(), "post_keys": f.postKeys.Load(), "title_keys": f.titleKeys.Load()}
}

type fixtureKey struct{}

func WithFixture(ctx context.Context, f *Fixture) context.Context {
	return context.WithValue(ctx, fixtureKey{}, f)
}
func fixture(ctx context.Context) *Fixture { return ctx.Value(fixtureKey{}).(*Fixture) }
