pub(crate) fn assert_witness<M: kla::Explore + std::fmt::Debug>(
    init: &M,
    label: &str,
    pred: impl Fn(&M) -> bool,
) {
    kla::checker(init.clone())
        .find(|s, _| pred(s))
        .unwrap()
        .unwrap_or_else(|| panic!("missing reachability witness: {label}"));
}
