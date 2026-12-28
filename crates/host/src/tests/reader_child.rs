#[test]
#[ignore = "the reader a test host starts for a document"]
fn source_reader_child() {
    if std::env::var_os(crate::reader_policy::TEST_READER_ENV).is_none() {
        return;
    }
    std::thread::Builder::new()
        .stack_size(crate::COMMAND_STACK_BYTES)
        .spawn(|| alpha2_host_readers::main())
        .expect("a thread")
        .join()
        .expect("the reader");
}
