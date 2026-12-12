//! Public loader sets may encapsulate private source types without lint allowances.

#![deny(private_bounds)]

use gqlift_loader::{Loader, MappedLoader, Serve, Source, SourceRows, drive};

#[derive(Default)]
struct PrivateSource;

impl Source for PrivateSource {
    type Context = ();
    type Key = u8;
    type Value = u8;
    type Error = std::io::Error;

    fn fetch(&self, (): &(), keys: &[u8]) -> impl Future<Output = SourceRows<u8, u8, Self::Error>> {
        std::future::ready(Ok(keys.iter().map(|&key| (key, Ok(key))).collect()))
    }
}

gqlift_loader::loaders! {
    /// A public set whose source type stays private.
    pub struct PublicLoaders {
        private: Loader<PrivateSource>,
    }
}

#[test]
fn public_named_loaders_can_encapsulate_private_sources() {
    let loaders = PublicLoaders {
        private: Loader::new(PrivateSource),
    };
    let loaded = futures::executor::block_on(drive(loaders.private.load(7), &loaders, &()))
        .expect("private source should load successfully");
    assert_eq!(*loaded, 7);
}

gqlift_loader::loaders! {
    #[derive(Default)]
    struct Generic<S, const N: usize = 1>
    where
        S: Source,
    {
        #[cfg(any())]
        absent: Undefined,
        values: Loader<S>,
        #[cfg_attr(all(), cfg(any()))]
        also_absent: Undefined,
        #[cfg(all())]
        other: Loader<S>,
    }
}

gqlift_loader::loaders! {
    #[cfg(any())]
    struct Disabled { invalid: Undefined }
}

gqlift_loader::loaders! {
    struct Borrowed<'a, L, __GqliftContext> {
        values: &'a L,
        more: __GqliftContext,
    }
}

#[test]
fn generic_and_conditional_fields_serve_only_enabled_loaders() {
    let owned = Generic::<PrivateSource, 2>::default();
    let loaders = Borrowed {
        values: &owned,
        more: Loader::<PrivateSource>::default(),
    };
    let (a, b, c) = futures::executor::block_on(drive(
        async {
            futures::join!(
                loaders.values.values.load(1),
                loaders.values.other.load(2),
                loaders.more.load(3)
            )
        },
        &loaders,
        &(),
    ));
    assert_eq!((*a.unwrap(), *b.unwrap(), *c.unwrap()), (1, 2, 3));
}

#[test]
fn all_fields_can_be_disabled() {
    gqlift_loader::loaders! {
        struct Empty {
            #[cfg(any())]
            removed: Undefined,
        }
    }
    assert_eq!(
        futures::executor::block_on(drive(async { 7 }, &Empty {}, &())),
        7
    );
}

#[test]
fn mapped_loader_fields_infer_the_source_context_and_borrow_the_request() {
    struct Request<'a> {
        reads: &'a (),
    }
    gqlift_loader::loaders! {
        struct Reads<'a> {
            users: MappedLoader<PrivateSource, Request<'a>>,
        }
    }

    let reads = ();
    let request = Request { reads: &reads };
    let loaders = Reads {
        users: Loader::new(PrivateSource).map_context(|cx| cx.reads),
    };
    let result = futures::executor::block_on(drive(loaders.users.load(9), &loaders, &request));
    assert_eq!(*result.unwrap(), 9);
}
