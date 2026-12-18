use smol_str::SmolStr;

use super::symbol_picker::*;

fn sym(s: &str) -> SmolStr {
    SmolStr::new(s)
}

fn visible_symbols(model: &SymbolPickerModel, side: SymbolPickerSide) -> Vec<SmolStr> {
    model
        .visible_ids(side)
        .iter()
        .map(|&id| model.entry(id).expect("entry").symbol.clone())
        .collect()
}

#[test]
fn model_initialization_ordering_and_mutual_exclusion() {
    let available = vec![
        sym("SOL/USDT:USDT"),
        sym("BTC/USDT:USDT"),
        sym("ETH/USDT:USDT"),
        sym("BTC/USDT:USDT"),
    ];
    let selected = vec![
        sym(" ETH/USDT:USDT "),
        sym("   "),
        sym("OFFLINE/USDT:USDT"),
        sym("ETH/USDT:USDT"),
    ];
    let model = SymbolPickerModel::new(available, &selected);

    assert_eq!(model.available_count(), 3);
    assert_eq!(model.total_selected_count(), 2);
    assert_eq!(model.total_available_count(), 2);
    assert_eq!(model.highlighted(SymbolPickerSide::Selected), None);
    assert_eq!(model.highlighted(SymbolPickerSide::Available), None);
    assert_eq!(
        model.draft_selected(),
        vec![sym("ETH/USDT:USDT"), sym("OFFLINE/USDT:USDT")]
    );
    assert_eq!(
        visible_symbols(&model, SymbolPickerSide::Selected),
        vec![sym("ETH/USDT:USDT"), sym("OFFLINE/USDT:USDT")]
    );
    assert_eq!(
        visible_symbols(&model, SymbolPickerSide::Available),
        vec![sym("BTC/USDT:USDT"), sym("SOL/USDT:USDT")]
    );
    let offline_id = model.visible_ids(SymbolPickerSide::Selected)[1];
    assert!(!model.entry(offline_id).expect("offline entry").available);
}

#[test]
fn model_add_remove_incremental_ordering_and_clear() {
    let available = vec![
        sym("ADA/USDT:USDT"),
        sym("BTC/USDT:USDT"),
        sym("ETH/USDT:USDT"),
        sym("SOL/USDT:USDT"),
    ];
    let mut model = SymbolPickerModel::new(available, &[]);

    assert!(model.add_right_visible(2));
    assert!(model.add_right_visible(1));
    assert_eq!(
        model.draft_selected(),
        vec![sym("BTC/USDT:USDT"), sym("ETH/USDT:USDT")]
    );
    assert_eq!(
        visible_symbols(&model, SymbolPickerSide::Available),
        vec![sym("ADA/USDT:USDT"), sym("SOL/USDT:USDT")]
    );

    assert!(model.remove_left_visible(1));
    assert_eq!(model.draft_selected(), vec![sym("BTC/USDT:USDT")]);
    assert_eq!(
        visible_symbols(&model, SymbolPickerSide::Available),
        vec![
            sym("ADA/USDT:USDT"),
            sym("ETH/USDT:USDT"),
            sym("SOL/USDT:USDT")
        ]
    );

    assert!(model.clear_selected());
    assert_eq!(model.total_selected_count(), 0);
    assert_eq!(model.total_available_count(), 4);
    assert!(!model.clear_selected());
}

#[test]
fn model_nucleo_search_incremental_and_add_all_matches() {
    let available = vec![
        sym("BTC/USDC:USDC"),
        sym("BTC/USDT:USDT"),
        sym("ETH/USDC:USDC"),
        sym("ETH/USDT:USDT"),
        sym("SOL/USDT:USDT"),
    ];
    let mut model = SymbolPickerModel::new(available, &[sym("ETH/USDT:USDT")]);

    assert!(!model.can_add_right_matches());
    assert!(model.set_query(SymbolPickerSide::Available, "btcus"));
    assert!(model.can_add_right_matches());
    let right = visible_symbols(&model, SymbolPickerSide::Available);
    assert_eq!(right, vec![sym("BTC/USDC:USDC"), sym("BTC/USDT:USDT")]);

    assert!(model.set_query(SymbolPickerSide::Available, "btc usdt"));
    assert_eq!(
        visible_symbols(&model, SymbolPickerSide::Available),
        vec![sym("BTC/USDT:USDT")]
    );

    assert!(model.add_all_right_matches());
    assert!(!model.can_add_right_matches());
    assert_eq!(
        model.draft_selected(),
        vec![sym("BTC/USDT:USDT"), sym("ETH/USDT:USDT")]
    );

    assert!(model.set_query(SymbolPickerSide::Available, "btc"));
    assert_eq!(
        visible_symbols(&model, SymbolPickerSide::Available),
        vec![sym("BTC/USDC:USDC")]
    );
    assert!(model.remove_left_visible(0));
    assert_eq!(
        visible_symbols(&model, SymbolPickerSide::Available),
        vec![sym("BTC/USDC:USDC"), sym("BTC/USDT:USDT")]
    );
}

#[test]
fn model_left_query_incremental_add_preserves_score_and_newest_tiebreak() {
    let available = vec![
        sym("BTC/USDC:USDC"),
        sym("BTC/USDT:USDT"),
        sym("SOL/USDT:USDT"),
    ];
    let mut model = SymbolPickerModel::new(available, &[sym("BTC/USDC:USDC")]);
    assert!(model.set_query(SymbolPickerSide::Selected, "btc"));
    assert!(model.add_right_visible(0));
    let left = visible_symbols(&model, SymbolPickerSide::Selected);
    assert_eq!(left, vec![sym("BTC/USDT:USDT"), sym("BTC/USDC:USDC")]);
}

#[test]
fn model_silent_highlight_and_keyboard_navigation() {
    let available = vec![
        sym("AAA/USDT:USDT"),
        sym("BBB/USDT:USDT"),
        sym("CCC/USDT:USDT"),
    ];
    let mut model = SymbolPickerModel::new(available, &[]);

    assert!(!model.activate_highlighted(SymbolPickerSide::Available));
    assert_eq!(model.total_selected_count(), 0);

    assert_eq!(
        model.move_highlight(SymbolPickerSide::Available, 1),
        Some(0)
    );
    assert_eq!(
        model.move_highlight(SymbolPickerSide::Available, -1),
        Some(2)
    );
    assert_eq!(
        model.move_highlight(SymbolPickerSide::Available, 1),
        Some(0)
    );
    assert!(model.activate_highlighted(SymbolPickerSide::Available));
    assert_eq!(model.draft_selected(), vec![sym("AAA/USDT:USDT")]);
    assert_eq!(model.highlighted(SymbolPickerSide::Available), None);
    assert_eq!(model.highlighted(SymbolPickerSide::Selected), None);
}

#[test]
fn model_reconcile_available_preserves_draft_queries_and_flips_offline() {
    let available = vec![sym("BTC/USDT:USDT"), sym("ETH/USDT:USDT")];
    let mut model =
        SymbolPickerModel::new(available, &[sym("ETH/USDT:USDT"), sym("SOL/USDT:USDT")]);
    assert!(model.set_query(SymbolPickerSide::Selected, "s"));
    assert!(model.set_query(SymbolPickerSide::Available, "b"));

    assert!(!model.reconcile_available(vec![sym("ETH/USDT:USDT"), sym("BTC/USDT:USDT")]));

    let next = vec![sym("BTC/USDT:USDT"), sym("SOL/USDT:USDT")];
    assert!(model.reconcile_available(next));
    assert_eq!(model.query(SymbolPickerSide::Selected), "s");
    assert_eq!(model.query(SymbolPickerSide::Available), "b");
    assert_eq!(
        model.draft_selected(),
        vec![sym("ETH/USDT:USDT"), sym("SOL/USDT:USDT")]
    );
    let eth_id = model
        .selected_rev()
        .iter()
        .copied()
        .find(|&id| model.entry(id).expect("entry").symbol == "ETH/USDT:USDT")
        .expect("eth present");
    let sol_id = model
        .selected_rev()
        .iter()
        .copied()
        .find(|&id| model.entry(id).expect("entry").symbol == "SOL/USDT:USDT")
        .expect("sol present");
    assert!(!model.entry(eth_id).expect("eth").available);
    assert!(model.entry(sol_id).expect("sol").available);
}
