//> using scala 3.10.1
//> using dep com.github.ghostdogpr::caliban:3.2.1
//> using dep dev.zio::zio-json:1.0.0

import caliban.*
import caliban.schema.Schema
import caliban.schema.ArgBuilder.auto.*
import caliban.schema.Schema.auto.*
import com.github.plokhotnyuk.jsoniter_scala.core.writeToString
import caliban.Value.*
import caliban.InputValue.*
import zio.*
import zio.query.*
import zio.json.*
import zio.json.ast.Json
import com.sun.net.httpserver.HttpServer
import java.net.InetSocketAddress
import java.nio.charset.StandardCharsets.UTF_8
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicInteger

object Main {
  case class Id(value: String)
  given Schema[Any, Id] = Schema.scalarSchema("ID", None, None, None, id => StringValue(id.value))
  case class FirstArgs(first: Int)
  case class User(id: Id, posts: FirstArgs => ZQuery[Fixture, Nothing, List[Post]])
  case class Post(id: Id, score: Int, active: Boolean,
                  title: ZQuery[Fixture, Nothing, String], subtitle: ZQuery[Fixture, Nothing, Option[String]])
  case class Query(users: ZQuery[Fixture, Nothing, List[User]])
  given Schema[Fixture, Post] = Schema.gen
  given Schema[Fixture, User] = Schema.gen
  given Schema[Fixture, Query] = Schema.gen
  case class LoadPosts(key: Int) extends Request[Nothing, List[Int]]
  case class LoadTitle(key: Int) extends Request[Nothing, String]

  class Fixture(val input: Map[String, Json]) {
    def text(name: String): String = input.get(name) match {
      case Some(Json.Str(s)) if s.nonEmpty => s
      case _ => throw IllegalArgumentException(s"invalid $name")
    }
    def integer(name: String, min: Int, max: Int): Int = input.get(name) match {
      case Some(Json.Num(n)) if n.intValueExact() >= min && n.intValueExact() <= max => n.intValueExact()
      case _ => throw IllegalArgumentException(s"invalid $name")
    }
    val rows = integer("rows", 1, 1000)
    val unique = integer("unique_keys", 1, rows)
    val length = integer("string_bytes", 16, 4096)
    text("operation"); text("query")
    input.get("delay_index").foreach {
      case Json.Num(n) if n.signum() >= 0 && n.toBigIntegerExact() != null => ()
      case _ => throw IllegalArgumentException("invalid delay_index")
    }
    val pattern = text("pattern").codePoints().toArray
    val suffix = String((0 until length - 8).map(i => pattern(i % pattern.length)).toArray, 0, length - 8)
    val users = (0 until rows).map(i => user(i % unique)).toList
    val posts = (0 until unique).map(i => List(i, (i + 1) % unique, i)).toArray
    val titles = (0 until unique).map(i => f"$i%08x" + suffix).toArray
    val loads = AtomicInteger()
    val postKeys = AtomicInteger()
    val titleKeys = AtomicInteger()
    def stats: String = s"""{"post_delay_ms":0,"title_delay_ms":0,"loads":${loads.get()},"post_keys":${postKeys.get()},"title_keys":${titleKeys.get()}}"""
  }
  val postsSource = new DataSource.Batched[Fixture, LoadPosts] {
    val identifier = "posts"
    def run(requests: Chunk[LoadPosts])(implicit trace: Trace): ZIO[Fixture, Nothing, CompletedRequestMap] =
      ZIO.serviceWithZIO[Fixture] { state =>
        state.loads.incrementAndGet(); state.postKeys.addAndGet(requests.size)
        ZIO.yieldNow.as(CompletedRequestMap.fromIterableWith(requests)(identity, req => Exit.succeed(state.posts(req.key))))
      }
  }
  val titlesSource = new DataSource.Batched[Fixture, LoadTitle] {
    val identifier = "titles"
    def run(requests: Chunk[LoadTitle])(implicit trace: Trace): ZIO[Fixture, Nothing, CompletedRequestMap] =
      ZIO.serviceWithZIO[Fixture] { state =>
        state.loads.incrementAndGet(); state.titleKeys.addAndGet(requests.size)
        ZIO.yieldNow.as(CompletedRequestMap.fromIterableWith(requests)(identity, req => Exit.succeed(state.titles(req.key))))
      }
  }
  def user(key: Int): User = User(Id(key.toString), args =>
    ZQuery.fromRequest(LoadPosts(key))(postsSource).map(_.take(args.first.max(0)).map(post)))
  def post(key: Int): Post = {
    val title = ZQuery.fromRequest(LoadTitle(key))(titlesSource)
    Post(Id(key.toString), key % 100, key % 2 == 0, title, title.map(Some(_)))
  }
  def inputValue(json: Json): InputValue = json match {
    case Json.Str(s) => StringValue(s)
    case Json.Num(n) => if (n.scale() <= 0) IntValue(n.toBigInteger) else FloatValue(n)
    case Json.Bool(b) => BooleanValue(b)
    case Json.Null => NullValue
    case Json.Arr(items) => ListValue(items.map(inputValue).toList)
    case Json.Obj(fields) => ObjectValue(fields.map((k, v) => k -> inputValue(v)).toMap)
  }
  def main(args: Array[String]): Unit = {
    require(sys.env.getOrElse("BENCH_DOCUMENT_CACHE", "none") == "none", "Caliban supports uncached queries")
    if (args.contains("--benchmark-info")) {
      println(s"""{"engine":"caliban","runtime":"${java.lang.System.getProperty("java.runtime.version")}","packages":{"caliban":"3.2.1","scala":"3.10.1"},"document_cache":"none","preparation":"parse-validate-per-request","cache_capacity":0,"loader":"ZQuery-request-local","source_wait":"ZIO.yieldNow-per-batch","http_adapter":"JDK-HttpServer-virtual-threads","query_execution":"batched","execution_threads":${java.lang.Runtime.getRuntime.availableProcessors()},"fixture":"fresh-per-request","response_cache":false}""")
      return
    }
    val runtime = Runtime.default
    def run[A](effect: ZIO[Any, Throwable, A]): A = Unsafe.unsafe { implicit unsafe => runtime.unsafe.run(effect).getOrThrowFiberFailure() }
    val api = graphQL[Fixture, Query, Unit, Unit](RootResolver(Query(ZQuery.fromZIO(ZIO.serviceWith[Fixture](_.users)))))
    val interpreter = run(api.interpreter)
    val config = Configurator.ExecutionConfiguration(queryExecution = caliban.execution.QueryExecution.Batched)
    val address = sys.env.getOrElse("GQLIFT_ADDR", "127.0.0.1:3000").split(":")
    val server = HttpServer.create(InetSocketAddress(address(0), address(1).toInt), 0)
    // Request handlers wait for ZIO on virtual threads; the ZIO compute pool
    // uses the JVM processor budget supplied by the harness.
    val pool = Executors.newVirtualThreadPerTaskExecutor()
    server.setExecutor(pool)
    server.createContext("/execute", exchange => {
      var status = 200
      val body = try {
        require(exchange.getRequestMethod == "POST", "expected POST")
        val bytes = exchange.getRequestBody.readNBytes(2 * 1024 * 1024 + 1)
        require(bytes.length <= 2 * 1024 * 1024, "request too large")
        val json = String(bytes, UTF_8).fromJson[Json].fold(error => throw IllegalArgumentException(error), identity)
        val input = json match {
          case Json.Obj(fields) => fields.toMap
          case _ => throw IllegalArgumentException("request must be an object")
        }
        val state = Fixture(input)
        val variables = input.get("variables") match {
          case None | Some(Json.Null) => Map.empty[String, InputValue]
          case Some(Json.Obj(fields)) => fields.map((k, v) => k -> inputValue(v)).toMap
          case _ => throw IllegalArgumentException("invalid variables")
        }
        val operation = input.get("operationName") match {
          case Some(Json.Str(name)) => Some(name)
          case None | Some(Json.Null) => None
          case _ => throw IllegalArgumentException("invalid operationName")
        }
        val response = run(Configurator.locally(config)(
          interpreter.execute(state.text("query"), operationName = operation, variables = variables))
          .provideEnvironment(ZEnvironment(state)))
        if (response.errors.nonEmpty) status = 400
        val result = writeToString(response)
        result.dropRight(1) + ",\"extensions\":" + state.stats + "}"
      } catch {
        case error: Exception =>
          status = 400
          s"""{"errors":[{"message":${Option(error.getMessage).getOrElse(error.getClass.getName).toJson}}]}"""
      }
      val bytes = body.getBytes(UTF_8)
      exchange.getResponseHeaders.set("Content-Type", "application/json")
      exchange.sendResponseHeaders(status, bytes.length)
      exchange.getResponseBody.write(bytes)
      exchange.close()
    })
    java.lang.Runtime.getRuntime.addShutdownHook(Thread(() => { server.stop(0); pool.shutdownNow(); () }))
    server.start()
  }
}
