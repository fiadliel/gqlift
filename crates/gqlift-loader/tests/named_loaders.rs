//! Public loader sets may encapsulate private source types without lint allowances.

#![deny(private_bounds)]

use gqlift_loader::{Loader, Source, SourceRows, drive};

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
