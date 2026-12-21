#![no_main]

// use conjure_cp_essence_parser::util::get_tree;
use libfuzzer_sys::fuzz_target;
use conjure_cp::{pipeline::{Config, Pipeline}};
use conjure_cp::settings::QuantifiedExpander;
use conjure_cp_rules as _;
use conjure_cp::solutions::SolutionOptions;
#[path = "../mini_essence/mod.rs"]
mod mini_essence;
use crate::mini_essence::grammar::Problem;

fuzz_target!(|data: Problem| {
    let source = data.transform();
    
    // line can be uncommented to see string representations of the models that are being generated
    // print!("{}", source.as_str());

    let pipeline = Pipeline::new(Config {
        comprehension_expander: QuantifiedExpander::Native,
        ..Default::default()
    })
    .expect("the linked default rule sets should resolve");
    
    if let Ok(model) = pipeline.compile(source.as_str(), None) {
       let _ = pipeline.solve(model, &SolutionOptions::default());
    };

});
