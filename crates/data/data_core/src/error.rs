pub trait LocalizedError {
    fn i18n_key(&self) -> &'static str;
}
