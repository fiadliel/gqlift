use super::*;

#[test]
fn loaded_debug_formats_only_the_selected_row() {
    let loaded = Loaded {
        batch: Arc::from(["first", "second"]),
        row: 1,
    };
    assert_eq!(format!("{loaded:?}"), "Loaded(\"second\")");
}

#[test]
fn projections_borrow_non_clone_children_and_support_unsized_targets() {
    struct Address<'a> {
        city: &'a str,
    }
    struct Person<'a> {
        address: Address<'a>,
        scores: Vec<u8>,
    }

    let city_name = String::from("Copenhagen");
    let person = Loaded::from(Person {
        address: Address { city: &city_name },
        scores: vec![3, 5, 8],
    });
    let address: Projected<Person<'_>, Address<'_>> = person.project(|p| &p.address);
    let address_clone = address.clone();
    assert!(std::ptr::eq(&raw const *address, &raw const person.address));
    assert!(std::ptr::eq(&raw const *address, &raw const *address_clone));
    assert!(std::ptr::eq(
        &raw const **address.parent(),
        &raw const *person,
    ));

    let city: Projected<Person<'_>, str> = person.project(|p| p.address.city);
    let scores: Projected<Person<'_>, [u8]> = person.project(|p| p.scores.as_slice());
    let scores_clone = scores.clone();
    assert_eq!(format!("{city:?}"), "Projected(\"Copenhagen\")");
    assert_eq!(format!("{scores:?}"), "Projected([3, 5, 8])");

    drop(person);
    drop(address);
    drop(scores);
    assert_eq!(address_clone.city, city_name);
    assert_eq!(&*city, city_name);
    assert_eq!(&*scores_clone, &[3, 5, 8]);
    let sibling = address_clone.parent().project(|p| p.scores.as_slice());
    drop(address_clone);
    assert_eq!(&*sibling, &[3, 5, 8]);
}

#[test]
fn optional_projection_absence_does_not_retain_the_batch() {
    let loaded = Loaded::from(None::<u8>);
    assert!(loaded.project_opt(Option::as_ref).is_none());
    assert_eq!(Arc::strong_count(&loaded.batch), 1);
}

#[test]
fn optional_projections_retain_non_clone_rows_and_support_borrowed_unsized_targets() {
    fn assert_send_sync(_: &(impl Send + Sync)) {}

    struct Address<'a> {
        city: &'a str,
    }
    struct Person<'a> {
        address: Option<Address<'a>>,
        scores: Option<Vec<u8>>,
    }

    let city_name = String::from("Copenhagen");
    let person = Loaded {
        batch: Arc::from([
            Person {
                address: None,
                scores: None,
            },
            Person {
                address: Some(Address { city: &city_name }),
                scores: Some(vec![3, 5, 8]),
            },
        ]),
        row: 1,
    };
    let weak = Arc::downgrade(&person.batch);
    let address: Projected<Person<'_>, Address<'_>> =
        person.project_opt(|p| p.address.as_ref()).unwrap();
    assert_send_sync(&address);
    assert!(std::ptr::eq(
        &raw const *address,
        person.address.as_ref().unwrap()
    ));
    assert!(std::ptr::eq(
        &raw const **address.parent(),
        &raw const *person
    ));
    let address_clone = address.clone();
    assert!(std::ptr::eq(&raw const *address, &raw const *address_clone));

    let city: Projected<Person<'_>, str> = person
        .project_opt(|p| p.address.as_ref().map(|address| address.city))
        .unwrap();
    let scores: Projected<Person<'_>, [u8]> = person.project_opt(|p| p.scores.as_deref()).unwrap();
    assert_eq!(format!("{city:?}"), "Projected(\"Copenhagen\")");
    assert_eq!(format!("{scores:?}"), "Projected([3, 5, 8])");

    drop(person);
    drop(address);
    assert_eq!(address_clone.city, city_name);
    assert_eq!(&*city, city_name);
    assert_eq!(&*scores, &[3, 5, 8]);
    drop(address_clone);
    drop(city);
    assert!(weak.upgrade().is_some());
    drop(scores);
    assert!(weak.upgrade().is_none());
}

#[test]
#[should_panic(expected = "optional projection became absent")]
fn optional_projection_panics_if_its_selector_becomes_absent() {
    struct Value {
        present: AtomicBool,
        value: usize,
    }
    let loaded = Loaded {
        batch: Arc::from([Value {
            present: AtomicBool::new(true),
            value: 42,
        }]),
        row: 0,
    };
    let projected = loaded
        .project_opt(|value| {
            value
                .present
                .load(Ordering::Relaxed)
                .then_some(&value.value)
        })
        .unwrap();
    loaded.present.store(false, Ordering::Relaxed);
    assert_eq!(*projected, 42);
}
