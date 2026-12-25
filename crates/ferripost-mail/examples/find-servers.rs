//! Shows which mail servers Ferripost finds for an address:
//! cargo run -p ferripost-mail --example find-servers -- you@example.com

use ferripost_mail::server_lookup::{LiveNetwork, find_mail_servers};

#[tokio::main]
async fn main() {
    let network = LiveNetwork::new().expect("network");
    for address in std::env::args().skip(1) {
        let start = std::time::Instant::now();
        let found = find_mail_servers(&address, true, &network).await;
        println!("{address} ({:.1?}): {found:#?}", start.elapsed());
    }
}
