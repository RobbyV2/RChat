use super::*;
#[test]
fn instant_runoff_transfers_and_breaks_ties_deterministically() {
    let (rounds, winner) = instant_runoff(&[1, 2, 3], &[vec![1], vec![1, 2], vec![2]]);
    assert_eq!(
        (rounds.len(), winner),
        (1, Some(1)),
        "a first-round majority"
    );
    let ballots = vec![vec![1, 3], vec![1], vec![2], vec![2, 1], vec![3, 2]];
    let (rounds, winner) = instant_runoff(&[1, 2, 3], &ballots);
    let shape: Vec<(Vec<i64>, i64, Option<i64>)> = rounds
        .iter()
        .map(|r| {
            (
                r.counts.iter().map(|c| c.count).collect(),
                r.exhausted,
                r.eliminated,
            )
        })
        .collect();
    assert_eq!(
        shape,
        vec![(vec![2, 2, 1], 0, Some(3)), (vec![2, 3], 0, None)],
        "3 goes out and its ballot moves to 2"
    );
    assert_eq!(winner, Some(2));
    let (rounds, winner) = instant_runoff(
        &[1, 2, 3],
        &[vec![1], vec![2], vec![3, 1], vec![1, 2], vec![2]],
    );
    assert_eq!(rounds[0].eliminated, Some(3));
    assert_eq!(rounds[1].counts[0].count, 3);
    assert_eq!(winner, Some(1));
    let (rounds, winner) = instant_runoff(&[1, 2, 3, 4], &[vec![1], vec![2], vec![3], vec![4]]);
    assert_eq!(
        rounds.iter().map(|r| r.eliminated).collect::<Vec<_>>(),
        vec![Some(4), Some(3), Some(2), None],
        "an even tie eliminates the option listed last"
    );
    assert_eq!(winner, Some(1));
    let ballots = vec![
        vec![1, 2],
        vec![1, 2],
        vec![2, 3],
        vec![2, 3],
        vec![3],
        vec![4, 3],
        vec![4, 3],
        vec![5, 1],
    ];
    let (rounds, winner) = instant_runoff(&[1, 2, 3, 4, 5], &ballots);
    assert_eq!(
        rounds[0].eliminated,
        Some(5),
        "5 had the fewest first choices"
    );
    assert_eq!(
        rounds[1].counts.iter().map(|c| c.count).collect::<Vec<_>>(),
        vec![3, 2, 1, 2]
    );
    assert_eq!(rounds[1].eliminated, Some(3));
    assert_eq!(
        rounds[2].counts.iter().map(|c| c.count).collect::<Vec<_>>(),
        vec![3, 2, 2]
    );
    assert_eq!(rounds[2].exhausted, 1);
    assert_eq!(
        rounds[2].eliminated,
        Some(4),
        "2 and 4 tie now and in every earlier round: the later one goes"
    );
    assert_eq!(winner, Some(1));
    let tie = instant_runoff(
        &[1, 2, 3],
        &[
            vec![1],
            vec![1],
            vec![2],
            vec![2, 3],
            vec![3],
            vec![3, 2],
            vec![2],
        ],
    );
    assert_eq!(
        tie.0[0].counts.iter().map(|c| c.count).collect::<Vec<_>>(),
        vec![2, 3, 2]
    );
    assert_eq!(
        tie.0[0].eliminated,
        Some(3),
        "1 and 3 tie in round 1: the later one goes"
    );
    let (rounds, winner) = instant_runoff(
        &[1, 2, 3],
        &[vec![3, 2], vec![1], vec![1], vec![2], vec![2], vec![3]],
    );
    assert_eq!(rounds[0].eliminated, Some(3));
    assert_eq!(
        rounds[1].counts.iter().map(|c| c.count).collect::<Vec<_>>(),
        vec![2, 3]
    );
    assert_eq!(winner, Some(2));
    let (rounds, winner) = instant_runoff(&[1, 2], &[vec![1], vec![2], vec![1, 2], vec![2, 1]]);
    assert_eq!(
        rounds[0].eliminated,
        Some(2),
        "a two-way tie: the later option goes"
    );
    assert_eq!(winner, Some(1));
    let (rounds, winner) = instant_runoff(
        &[1, 2, 3],
        &[vec![2], vec![3], vec![3], vec![1, 2], vec![2]],
    );
    assert_eq!(rounds[0].eliminated, Some(1));
    assert_eq!(
        rounds[1].counts.iter().map(|c| c.count).collect::<Vec<_>>(),
        vec![3, 2]
    );
    assert_eq!(winner, Some(2));
    let (rounds, winner) = instant_runoff(&[1, 2, 3], &[vec![1], vec![2, 3], vec![3]]);
    assert_eq!(
        rounds[0].eliminated,
        Some(3),
        "all tie: the last listed goes"
    );
    assert_eq!(
        rounds[1].counts.iter().map(|c| c.count).collect::<Vec<_>>(),
        vec![1, 1]
    );
    assert_eq!(rounds[1].exhausted, 1, "a partial ballot runs out");
    assert_eq!(
        rounds[1].eliminated,
        Some(2),
        "still tied: round 1 had them equal too, so the later one goes"
    );
    assert_eq!(winner, Some(1));
    assert_eq!(
        instant_runoff(&[1, 2], &[]),
        (
            vec![RunoffRound {
                counts: vec![
                    OptionCount {
                        option_id: 1,
                        count: 0
                    },
                    OptionCount {
                        option_id: 2,
                        count: 0
                    }
                ],
                exhausted: 0,
                eliminated: None
            }],
            None
        )
    );
}

#[test]
fn earlier_rounds_break_ties_for_last_place() {
    let ballots = vec![
        vec![1],
        vec![1],
        vec![1],
        vec![2],
        vec![2],
        vec![3],
        vec![3],
        vec![4],
        vec![4, 2],
        vec![5, 3],
    ];
    let (rounds, _) = instant_runoff(&[1, 2, 3, 4, 5], &ballots);
    assert_eq!(rounds[0].eliminated, Some(5));
    assert_eq!(
        rounds[1].counts.iter().map(|c| c.count).collect::<Vec<_>>(),
        vec![3, 2, 3, 2]
    );
    assert_eq!(
        rounds[1].eliminated,
        Some(4),
        "2 and 4 tie on 2; in round 1 they also tie, so the later one (4) goes"
    );
    assert_eq!(
        rounds[2].counts.iter().map(|c| c.count).collect::<Vec<_>>(),
        vec![3, 3, 3]
    );
    assert_eq!(
        rounds[2].eliminated,
        Some(2),
        "a three-way tie: round 2 had 2 behind 1 and 3, so 2 goes"
    );
    let ballots = vec![
        vec![1],
        vec![1],
        vec![2],
        vec![2],
        vec![3],
        vec![3],
        vec![3, 2],
        vec![4, 1],
    ];
    let (rounds, winner) = instant_runoff(&[1, 2, 3, 4], &ballots);
    assert_eq!(rounds[0].eliminated, Some(4));
    assert_eq!(
        rounds[1].counts.iter().map(|c| c.count).collect::<Vec<_>>(),
        vec![3, 2, 3]
    );
    assert_eq!(rounds[1].eliminated, Some(2));
    assert_eq!(
        rounds[2].counts.iter().map(|c| c.count).collect::<Vec<_>>(),
        vec![3, 3]
    );
    assert_eq!(rounds[2].exhausted, 2);
    assert_eq!(
        rounds[2].eliminated,
        Some(1),
        "1 and 3 tie in rounds 3 and 2, but 1 had fewer in round 1"
    );
    assert_eq!(winner, Some(3));
    let ballots = vec![
        vec![1],
        vec![1],
        vec![2],
        vec![2],
        vec![2],
        vec![3],
        vec![3],
        vec![3],
        vec![4, 1],
        vec![4, 1],
        vec![1],
    ];
    let (rounds, _) = instant_runoff(&[1, 2, 3, 4], &ballots);
    assert_eq!(rounds[0].eliminated, Some(4));
    assert_eq!(
        rounds[1].counts.iter().map(|c| c.count).collect::<Vec<_>>(),
        vec![5, 3, 3]
    );
    assert_eq!(
        rounds[1].eliminated,
        Some(3),
        "2 and 3 tie and tied before too: the later one goes"
    );
    let ballots = vec![
        vec![2],
        vec![2],
        vec![2],
        vec![3],
        vec![3],
        vec![1],
        vec![1],
        vec![1],
        vec![1],
        vec![4, 3],
        vec![5, 2],
    ];
    let (rounds, _) = instant_runoff(&[1, 2, 3, 4, 5], &ballots);
    assert_eq!(rounds[0].eliminated, Some(5));
    assert_eq!(
        rounds[1].counts.iter().map(|c| c.count).collect::<Vec<_>>(),
        vec![4, 4, 2, 1]
    );
    assert_eq!(rounds[1].eliminated, Some(4));
    assert_eq!(
        rounds[2].counts.iter().map(|c| c.count).collect::<Vec<_>>(),
        vec![4, 4, 3]
    );
    assert_eq!(rounds[2].eliminated, Some(3));
    assert_eq!(
        rounds[3].counts.iter().map(|c| c.count).collect::<Vec<_>>(),
        vec![4, 4]
    );
    assert_eq!(rounds[3].eliminated, Some(2), "round 1 had 2 behind 1");
    assert_eq!(
        rounds[4].counts.iter().map(|c| c.count).collect::<Vec<_>>(),
        vec![4]
    );
    let ballots = vec![
        vec![1],
        vec![1],
        vec![1],
        vec![2],
        vec![2],
        vec![3],
        vec![3],
        vec![2, 1],
        vec![4, 3],
    ];
    let (rounds, _) = instant_runoff(&[1, 2, 3, 4], &ballots);
    assert_eq!(rounds[0].eliminated, Some(4));
    assert_eq!(
        rounds[1].counts.iter().map(|c| c.count).collect::<Vec<_>>(),
        vec![3, 3, 3]
    );
    assert_eq!(
        rounds[1].eliminated,
        Some(3),
        "a three-way tie: round 1 had 3 behind 1 and 2 (2 against 3), so 3 goes"
    );
}

#[test]
fn drafts_and_stored_definitions_share_the_same_option_and_deadline_rules() {
    let req: PollReq = serde_json::from_value(serde_json::json!({
        "question": "  Which? ", "kind": "multiple", "duration_seconds": 60,
        "options":[{"text":" Alpha ","emoji":"❤"},{"text":"Beta"}], "min_choices":1,"max_choices":2
    }))
    .unwrap();
    let draft = req.validate().unwrap();
    assert_eq!(draft.question, "Which?");
    let mut def = draft.definition(100).unwrap();
    assert_eq!(def.closes_at, Some(160));
    assert_eq!(def.options[0].emoji.as_deref(), Some("❤️"));
    def.options[0].id = "stable-option".to_owned();
    assert_eq!(validate_def("Which?", def.clone(), 100), Some(def.clone()));
    let mut broken = def.clone();
    broken.options[1].id = broken.options[0].id.clone();
    assert!(validate_def("Which?", broken, 100).is_none());
    let mut broken = def.clone();
    broken.options[1].text = "aLPhA".to_string();
    assert!(validate_def("Which?", broken, 100).is_none());
    assert!(validate_def("Which?", def, 101).is_none());
    assert_eq!(option_emoji(Some("👍🏾")).unwrap().as_deref(), Some("👍🏾"));
    assert!(option_emoji(Some("abc")).is_err());
}

#[test]
fn signed_ballots_and_grouped_database_counts_match_for_all_kinds() {
    let ids = [1, 2, 3];
    for kind in [
        PollKind::Single,
        PollKind::Multiple,
        PollKind::Ranked,
        PollKind::YesNo,
        PollKind::Rating,
    ] {
        let rules = VoteRules {
            kind,
            min: 1,
            max: 2,
            scale: (kind == PollKind::Rating).then_some(10),
        };
        let (options, value) = match kind {
            PollKind::Rating => (vec![], Some(7)),
            PollKind::Multiple | PollKind::Ranked => (vec![2, 1], None),
            _ => (vec![1], None),
        };
        let sql = check_ballot(kind, 1, 2, rules.scale, &ids, &options, value).unwrap();
        let received = rules.recorded(&ids, sql.clone()).unwrap();
        assert_eq!(sql, received);
        assert_eq!(rules.recorded(&ids, vec![]), Some(vec![]));
        let mut bad = sql.clone();
        bad[0].1 = 11;
        assert!(rules.recorded(&ids, bad).is_none());
        let result = tally(kind, rules.scale, &ids, &[sql.clone(), received.clone()]);
        if kind == PollKind::Ranked {
            assert_eq!(result, ranked_tally(&ids, &[sql, received]));
            assert_eq!(result.winner, Some(2));
        } else {
            let grouped = sql.into_iter().map(|pair| (pair, 2)).collect::<Groups>();
            assert_eq!(result, counted(kind, rules.scale, &ids, &grouped));
        }
    }
    for closed in [false, true] {
        for voted in [false, true] {
            assert!(results_visible(ShowResults::Always, closed, voted));
            assert_eq!(
                results_visible(ShowResults::AfterVote, closed, voted),
                closed || voted
            );
            assert_eq!(
                results_visible(ShowResults::AfterClose, closed, voted),
                closed
            );
        }
    }
}
