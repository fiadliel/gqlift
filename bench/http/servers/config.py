"""Runtime families and supported document-cache policies for comparison servers."""

NODE_SERVERS = ("grafast", "mercurius-jit", "graphql-js", "graphql-yoga")
JVM_SERVERS = ("caliban", "graphql-java")
JIT_SERVERS = ("hotchocolate", *JVM_SERVERS)
SERVERS = (*NODE_SERVERS, "gqlgen", *JIT_SERVERS)


def family(engine):
    return "node" if engine in NODE_SERVERS else engine


def cache_policies(engine):
    if engine in ("mercurius-jit", "hotchocolate"):
        return ("prepared",)
    if engine == "caliban":
        return ("none",)
    return ("none", "prepared")


def default_cache(engine):
    return "none" if engine in ("graphql-js", "caliban", "graphql-java") else "prepared"
