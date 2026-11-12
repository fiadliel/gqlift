using System.Runtime.InteropServices;
using System.Text.Json;
using GreenDonut;
using HotChocolate;
using HotChocolate.Execution;
using HotChocolate.Fetching;
using HotChocolate.Types;

var cache = Environment.GetEnvironmentVariable("BENCH_DOCUMENT_CACHE") ?? "prepared";
if (cache != "prepared") throw new ArgumentException("Hot Chocolate requires prepared caching");
var batchOptions = new BatchDispatcherOptions();
if (Environment.GetEnvironmentVariable("BENCH_BATCH_SETTLE_US") is { } settle)
{
    if (!int.TryParse(settle, out var value) || value < 0 || value > 10_000_000)
        throw new ArgumentException("BENCH_BATCH_SETTLE_US must be between 0 and 10000000");
    batchOptions.BatchSettleTimeUs = value;
}
if (args.Contains("--benchmark-info"))
{
    Console.WriteLine(JsonSerializer.Serialize(new {
        engine = "hotchocolate", runtime = RuntimeInformation.FrameworkDescription,
        packages = new Dictionary<string, string> { ["HotChocolate.AspNetCore"] = "16.7.7" },
        document_cache = cache, preparation = "native-document-operation-cache", cache_capacity = 1024,
        loader = "GreenDonut-request-local", source_wait = "Task.Yield-per-batch",
        batch_settle_us = batchOptions.BatchSettleTimeUs, max_batch_wait_us = batchOptions.MaxBatchWaitTimeUs,
        execution_threads = Environment.ProcessorCount, fixture = "fresh-per-request", response_cache = false
    }));
    return;
}
var builder = WebApplication.CreateBuilder(args);
builder.Logging.ClearProviders();
builder.WebHost.UseUrls("http://" + (Environment.GetEnvironmentVariable("GQLIFT_ADDR") ?? "127.0.0.1:3000"));
builder.WebHost.ConfigureKestrel(options => options.Limits.MaxRequestBodySize = 2 * 1024 * 1024);
builder.Services.AddScoped<RequestState>();
builder.AddGraphQL().AddDataLoader<PostsLoader>().AddDataLoader<TitlesLoader>().AddQueryType<QueryType>().AddType<UserType>().AddType<PostType>()
    .AddDefaultBatchDispatcher(batchOptions)
    .ModifyOptions(options => {
        options.PreparedOperationCacheSize = 1024;
        options.OperationDocumentCacheSize = 1024;
    });
var app = builder.Build();
var executor = await app.Services.GetRequiredService<IRequestExecutorProvider>().GetExecutorAsync();
app.MapPost("/execute", async (HttpContext http) => {
    try
    {
        using var body = await JsonDocument.ParseAsync(http.Request.Body);
        var input = body.RootElement;
        var state = new Fixture(input);
        http.RequestServices.GetRequiredService<RequestState>().Value = state;
        var operation = OperationRequestBuilder.New().SetDocument(input.GetProperty("query").GetString()!)
            .SetGlobalState("fixture", state).SetServices(http.RequestServices);
        if (input.TryGetProperty("variables", out var variables)) operation.SetVariableValues(variables.GetRawText());
        if (input.TryGetProperty("operationName", out var name)) operation.SetOperationName(name.GetString());
        await using var result = await executor.ExecuteAsync(operation.Build(), http.RequestAborted);
        var response = result.ExpectOperationResult();
        http.Response.StatusCode = response.Errors is { Count: > 0 } ? 400 : 200;
        http.Response.ContentType = "application/json";
        var json = result.ToJson(false);
        await http.Response.WriteAsync(json[..^1] + ",\"extensions\":" + JsonSerializer.Serialize(state.Stats()) + "}");
    }
    catch (Exception error) when (error is JsonException or ArgumentException or System.Collections.Generic.KeyNotFoundException or InvalidOperationException)
    {
        http.Response.StatusCode = 400;
        await http.Response.WriteAsJsonAsync(new { errors = new[] { new { message = error.Message } } });
    }
});
await app.RunAsync();

sealed class RequestState { public Fixture Value { get; set; } = null!; }

sealed record UserRow(int Key);
sealed record PostRow(int Key);

sealed class Fixture
{
    public UserRow[] Users { get; }
    public PostRow[][] Posts { get; }
    public string[] Titles { get; }
    public int Loads, PostKeys, TitleKeys;

    public Fixture(JsonElement body)
    {
        int Integer(string name, int min, int max)
        {
            if (!body.TryGetProperty(name, out var item) || !item.TryGetInt32(out var value) || value < min || value > max)
                throw new ArgumentException($"invalid {name}");
            return value;
        }
        string Text(string name)
        {
            if (!body.TryGetProperty(name, out var item) || item.ValueKind != JsonValueKind.String || string.IsNullOrEmpty(item.GetString()))
                throw new ArgumentException($"invalid {name}");
            return item.GetString()!;
        }
        var rows = Integer("rows", 1, 1000);
        var unique = Integer("unique_keys", 1, rows);
        var length = Integer("string_bytes", 16, 4096);
        Text("operation"); Text("query");
        var pattern = Text("pattern").EnumerateRunes().Select(rune => rune.ToString()).ToArray();
        if (body.TryGetProperty("delay_index", out var delay) && !delay.TryGetUInt64(out _))
            throw new ArgumentException("invalid delay_index");
        var suffix = string.Concat(Enumerable.Range(0, length - 8).Select(i => pattern[i % pattern.Length]));
        Users = Enumerable.Range(0, rows).Select(i => new UserRow(i % unique)).ToArray();
        Posts = Enumerable.Range(0, unique).Select(i => new[] { new PostRow(i), new PostRow((i + 1) % unique), new PostRow(i) }).ToArray();
        Titles = Enumerable.Range(0, unique).Select(i => i.ToString("x8") + suffix).ToArray();
    }
    public object Stats() => new { post_delay_ms = 0, title_delay_ms = 0,
        loads = Loads, post_keys = PostKeys, title_keys = TitleKeys };
}

sealed class PostsLoader(IBatchScheduler scheduler, DataLoaderOptions options, RequestState request) : BatchDataLoader<int, PostRow[]>(scheduler, options)
{
    protected override async Task<IReadOnlyDictionary<int, PostRow[]>> LoadBatchAsync(IReadOnlyList<int> keys, CancellationToken token)
    {
        var state = request.Value;
        Interlocked.Increment(ref state.Loads);
        Interlocked.Add(ref state.PostKeys, keys.Count);
        await Task.Yield();
        return keys.ToDictionary(key => key, key => state.Posts[key]);
    }
}
sealed class TitlesLoader(IBatchScheduler scheduler, DataLoaderOptions options, RequestState request) : BatchDataLoader<int, string>(scheduler, options)
{
    protected override async Task<IReadOnlyDictionary<int, string>> LoadBatchAsync(IReadOnlyList<int> keys, CancellationToken token)
    {
        var state = request.Value;
        Interlocked.Increment(ref state.Loads);
        Interlocked.Add(ref state.TitleKeys, keys.Count);
        await Task.Yield();
        return keys.ToDictionary(key => key, key => state.Titles[key]);
    }
}
sealed class QueryType : ObjectType
{
    protected override void Configure(IObjectTypeDescriptor descriptor)
    {
        descriptor.Name("Query");
        descriptor.Field("users").Type<NonNullType<ListType<NonNullType<UserType>>>>().Resolve(context => {
            var state = context.GetGlobalState<Fixture>("fixture");
            return state.Users;
        });
    }
}
sealed class UserType : ObjectType<UserRow>
{
    protected override void Configure(IObjectTypeDescriptor<UserRow> descriptor)
    {
        descriptor.Name("User").BindFieldsExplicitly();
        descriptor.Field("id").Type<NonNullType<IdType>>().Resolve(context => context.Parent<UserRow>().Key.ToString());
        descriptor.Field("posts").Argument("first", argument => argument.Type<NonNullType<IntType>>())
            .Type<NonNullType<ListType<NonNullType<PostType>>>>().Resolve(async context => {
                var posts = await context.DataLoader<PostsLoader>().LoadAsync(context.Parent<UserRow>().Key, context.RequestAborted);
                return posts!.Take(Math.Max(0, context.ArgumentValue<int>("first"))).ToArray();
            });
    }
}
sealed class PostType : ObjectType<PostRow>
{
    protected override void Configure(IObjectTypeDescriptor<PostRow> descriptor)
    {
        descriptor.Name("Post").BindFieldsExplicitly();
        descriptor.Field("id").Type<NonNullType<IdType>>().Resolve(context => context.Parent<PostRow>().Key.ToString());
        descriptor.Field("score").Type<NonNullType<IntType>>().Resolve(context => context.Parent<PostRow>().Key % 100);
        descriptor.Field("active").Type<NonNullType<BooleanType>>().Resolve(context => context.Parent<PostRow>().Key % 2 == 0);
        descriptor.Field("title").Type<NonNullType<StringType>>().Resolve(async context =>
            await context.DataLoader<TitlesLoader>().LoadAsync(context.Parent<PostRow>().Key, context.RequestAborted));
        descriptor.Field("subtitle").Type<StringType>().Resolve(async context =>
            await context.DataLoader<TitlesLoader>().LoadAsync(context.Parent<PostRow>().Key, context.RequestAborted));
    }
}
