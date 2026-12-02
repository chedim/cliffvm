//! THE EVALUATOR CAN BE SHARED BETWEEN THREADS (docs/waves.md, section 5e: step 3 of the build order, "make a getter's evaluation safe to run beside another's"). A getter's value is computed from `&Core`; the threads that will compute a batch of
//! getters together all read ONE `Core`, so it must be `Sync`: every read that used to write a `Cell` or a `RefCell` (the entity's LRU clock, the set of entities a read wanted, the caches) writes an atomic or a lock now.
//! This file is the compile-time check; the runtime ones are in `eval_parallel_1143.rs`.
fn assert_sync<T: Sync>() {}
fn assert_send<T: Send>() {}

#[test]
fn the_core_and_what_an_evaluation_holds_are_sync_and_send() {
    assert_sync::<cliffvm::vm::Core>();
    assert_sync::<cliffvm::vm::Ent>();
    assert_send::<cliffvm::expr::V>();
    assert_sync::<cliffvm::expr::V>();
}
