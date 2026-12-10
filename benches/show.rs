use std::sync::Arc;

use criterion::{Criterion, criterion_group, criterion_main};
use delta_tui::{
    cli::Commands,
    config,
    term::{TermBackend, TestBuffer},
};

fn show(c: &mut Criterion) {
    c.bench_function("show", |b| {
        let mut terminal = TermBackend::Test {
            buffer: TestBuffer::new(80, 1000),
            events: vec![],
        };

        let args = delta_tui::cli::Args {
            command: Some(Commands::Show {
                reference: "f4de01c0a12794d7b42a77b2138aa64119b90ea5".into(),
            }),
            print: true,
            ..Default::default()
        };

        let config = Arc::new(config::init_config(args.config.clone()).unwrap());

        b.iter(|| {
            delta_tui::run(config.clone(), &args, &mut terminal).unwrap();
        })
    });
}

criterion_group! {
    name = benches;
    config = Criterion::default();
    targets = show
}
criterion_main!(benches);
