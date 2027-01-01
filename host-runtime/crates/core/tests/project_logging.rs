//! Run in a separate process because the application identity is installed once.
use streaming_host_core::Product;
use streaming_host_module_state::{diagnostic_logger, logging::owner};

#[test]
fn core_source_follows_the_validated_application_id() {
    assert_eq!(owner::core(), "host.runtime.core");
    let app = Product {
        id: "studio-2",
        name: "Studio Display Name",
        ..Product::DEFAULT
    };
    assert!(
        Product {
            id: "bad/id",
            ..app
        }
        .install()
        .is_err()
    );
    assert_eq!(owner::core(), "host.runtime.core");

    app.install().unwrap();
    assert_eq!(owner::core(), "studio-2-core");
    assert_eq!(
        diagnostic_logger(owner::core()).owner(),
        Some("studio-2-core")
    );
    assert_eq!(
        diagnostic_logger("other.provider").owner(),
        Some("other.provider")
    );
    assert!(Product::DEFAULT.install().is_err());
    assert_eq!(owner::core(), "studio-2-core");
}
