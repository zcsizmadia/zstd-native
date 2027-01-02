// The parser of `ZSTD_compressBlock_opt_generic()`, an expression that `opt.rs`
// includes in two functions: it stores the sequences of a block and its value
// is the start of the block's trailing literals.
//
// It uses the including function's variables and its `OPT_LEVEL` and `LDM`,
// and these macros of it:
//
// - `find!(matches, ip, iend, rep, ll0, min_match)` fills `matches` with the
//   matches at `ip` and returns their number (see `FindMatches::find`);
// - `chk!(p, n)` is the debug check that `n` bytes at `p` may be read;
// - with `skip!(OPT_LEVEL)`, a position is not searched when the next one
//   costs at most `within!()` more.
//
// Included, so that libzstd's parser compiles to the code it had before own
// mode shared it: as a function that is generic over the match finder, levels
// 11 to 22 were 1-5% slower, and as a macro (whose bounds checks all have one
// source location, which moves code) up to 5% on some files (#195).
{
    let mut ip = istart;
    let mut anchor = istart;
    let mut last_stretch = Optimal::default();

    let mut opt_ldm = OptLdm::new(ldm);
    if LDM {
        opt_ldm.get_next_match(0, (end - start) as u32);
    }
    // The LDM candidates are within the block (`OptLdm::get_next_match`
    // cuts them at its end), so the matches stay bounded by `iend`.
    let block_pos = |p: *const u8| (p as usize - istart as usize) as u32;
    let block_rest = |p: *const u8| (iend as usize - p as usize) as u32;

    // init
    stats.rescale_freqs::<OPT_LEVEL>(&buf[start..end], dict_costs.as_deref());
    ip = ip.wrapping_add((ip == prefix_start) as usize);

    // SAFETY (whole loop): see the module docs. Matches are searched at
    // `ip < ilimit` and `inr <= ilimit` (8 bytes before the block end);
    // literals are read at positions before `iend` (`ip + cur - 1` with
    // `cur <= last_pos`, `ip + cur < iend` checked); stored sequences stay
    // within the block (their lengths come from matches bounded by `iend`).
    unsafe {
        // Match Loop
        'main: while ip < ilimit {
            let mut cur: u32;
            let mut last_pos: u32;

            'shortest_path: {
                // find first match
                {
                    let litlen = (ip as usize - anchor as usize) as u32;
                    let ll0 = u32::from(litlen == 0);
                    #[allow(unused_mut)]
                    let mut nb_matches = find!(matches, ip, iend, rep, ll0, min_match) as usize;
                    if LDM {
                        opt_ldm.process_match_candidate(
                            matches,
                            &mut nb_matches,
                            block_pos(ip),
                            block_rest(ip),
                            min_match,
                        );
                    }
                    if nb_matches == 0 {
                        ip = ip.add(1);
                        continue 'main;
                    }

                    // Match found: store this solution, and eventually find
                    // more candidates. During this forward pass, `opt`
                    // stores stretches: a match followed by N literals.

                    // initialize opt[0]: only literals so far; their price
                    // is static for the forward pass, but the literal
                    // length price varies.
                    opt[0].mlen = 0;
                    opt[0].litlen = litlen;
                    opt[0].price = stats.ll_price::<OPT_LEVEL>(litlen);
                    opt[0].rep = *rep;

                    // large match -> immediate encoding
                    let max_ml = matches[nb_matches - 1].len;
                    let max_off_base = matches[nb_matches - 1].off;
                    if max_ml > sufficient_len {
                        last_stretch.litlen = 0;
                        last_stretch.mlen = max_ml;
                        last_stretch.off = max_off_base;
                        cur = 0;
                        last_pos = max_ml;
                        break 'shortest_path;
                    }

                    // set prices for first matches starting position == 0
                    debug_assert!(opt[0].price >= 0);
                    let mut pos = 1u32;
                    while pos < min_match {
                        let o = &mut opt[pos as usize];
                        o.price = MAX_PRICE;
                        o.mlen = 0;
                        o.litlen = litlen + pos;
                        pos += 1;
                    }
                    for m in &matches[..nb_matches] {
                        let off_base = m.off;
                        let end = m.len;
                        while pos <= end {
                            let match_price = stats.match_price::<OPT_LEVEL>(off_base, pos);
                            let sequence_price = opt[0].price + match_price;
                            let o = &mut opt[pos as usize];
                            o.mlen = pos;
                            o.off = off_base;
                            o.litlen = 0; // end of match
                            o.price = sequence_price + stats.ll_price::<OPT_LEVEL>(0);
                            pos += 1;
                        }
                    }
                    last_pos = pos - 1;
                    opt[pos as usize].price = MAX_PRICE;
                }

                // Pins the match length loop below (`while mlen >=
                // start_ml`), the hottest of btultra and btultra2 (levels
                // 18-22): its speed moved up to 4% with its placement mod
                // 64 (#34). The pad puts its first instruction at 16 mod
                // 64, the only placement measured at or above main's at
                // both levels 18 and 19 (at 0 mod 64, level 19 gains 3-4%
                // more but level 18 loses 1.5%). Not for btopt (levels 16-17),
                // which measured 0.5% slower with it and did not move
                // without it.
                if OPT_LEVEL == 2 {
                    align_hot_loop!(32);
                }
                // check further positions
                cur = 1;
                while cur <= last_pos {
                    let inr = ip.add(cur as usize);
                    debug_assert!(cur <= OPT_NUM);
                    let c = cur as usize;

                    // Fix current position with one literal if cheaper
                    {
                        let litlen = opt[c - 1].litlen + 1;
                        chk!(ip.add(c - 1), 1);
                        let price = opt[c - 1].price
                            + stats.lit_price::<OPT_LEVEL>(*ip.add(c - 1))
                            + stats.ll_incprice::<OPT_LEVEL>(litlen);
                        debug_assert!(price < 1_000_000_000); // overflow check
                        if price <= opt[c].price {
                            let prev_match = opt[c];
                            opt[c] = opt[c - 1];
                            opt[c].litlen = litlen;
                            opt[c].price = price;
                            if OPT_LEVEL >= 1 // additional check only for higher modes
                                && prev_match.litlen == 0 // replace a match
                                && stats.ll_incprice::<OPT_LEVEL>(1) < 0 // ll1 is cheaper than ll0
                                && ip.add(c) < iend
                            {
                                // check next position, in case it would be
                                // cheaper
                                chk!(ip.add(c), 1);
                                let lit = stats.lit_price::<OPT_LEVEL>(*ip.add(c));
                                let with1literal =
                                    prev_match.price + lit + stats.ll_incprice::<OPT_LEVEL>(1);
                                let with_more_literals =
                                    price + lit + stats.ll_incprice::<OPT_LEVEL>(litlen + 1);
                                if with1literal < with_more_literals
                                    && with1literal < opt[c + 1].price
                                {
                                    // update offset history - before it
                                    // disappears
                                    let prev = (cur - prev_match.mlen) as usize;
                                    debug_assert!(cur >= prev_match.mlen);
                                    let new_reps = new_rep(
                                        opt[prev].rep,
                                        prev_match.off,
                                        opt[prev].litlen == 0,
                                    );
                                    opt[c + 1] = prev_match; // mlen & offbase
                                    opt[c + 1].rep = new_reps;
                                    opt[c + 1].litlen = 1;
                                    opt[c + 1].price = with1literal;
                                    if last_pos < cur + 1 {
                                        last_pos = cur + 1;
                                    }
                                }
                            }
                        }
                    }

                    // Offset history is not updated during match comparison.
                    // Do it here, now that the match is selected and
                    // confirmed.
                    debug_assert!(cur >= opt[c].mlen);
                    if opt[c].litlen == 0 {
                        // just finished a match => alter offset history
                        let prev = (cur - opt[c].mlen) as usize;
                        opt[c].rep = new_rep(opt[prev].rep, opt[c].off, opt[prev].litlen == 0);
                    }

                    // last match must start at a minimum distance of 8 from
                    // oend
                    if inr > ilimit {
                        cur += 1;
                        continue;
                    }
                    if cur == last_pos {
                        break;
                    }
                    if skip!(OPT_LEVEL) && opt[c + 1].price <= opt[c].price + within!() {
                        // skip unpromising positions; about ~+6% speed,
                        // -0.01 ratio
                        cur += 1;
                        continue;
                    }

                    debug_assert!(opt[c].price >= 0);
                    {
                        let ll0 = u32::from(opt[c].litlen == 0);
                        let previous_price = opt[c].price;
                        let base_price = previous_price + stats.ll_price::<OPT_LEVEL>(0);
                        let reps = opt[c].rep;
                        #[allow(unused_mut)]
                        let mut nb_matches = find!(matches, inr, iend, &reps, ll0, min_match) as usize;
                        if LDM {
                            opt_ldm.process_match_candidate(
                                matches,
                                &mut nb_matches,
                                block_pos(inr),
                                block_rest(inr),
                                min_match,
                            );
                        }
                        if nb_matches == 0 {
                            cur += 1;
                            continue;
                        }

                        let longest_ml = matches[nb_matches - 1].len;
                        if longest_ml > sufficient_len
                            || cur + longest_ml >= OPT_NUM
                            || ip.add((cur + longest_ml) as usize) >= iend
                        {
                            last_stretch.mlen = longest_ml;
                            last_stretch.off = matches[nb_matches - 1].off;
                            last_stretch.litlen = 0;
                            last_pos = cur + longest_ml;
                            break 'shortest_path;
                        }

                        // set prices using matches found at position == cur
                        for match_nb in 0..nb_matches {
                            let offset = matches[match_nb].off;
                            let last_ml = matches[match_nb].len;
                            let start_ml = if match_nb > 0 {
                                matches[match_nb - 1].len + 1
                            } else {
                                min_match
                            };
                            // the price without the match length part
                            // (`base_price + ZSTD_getMatchPrice()` is the
                            // same wrapping sum)
                            let off_price = (base_price as u32)
                                .wrapping_add(stats.match_off_price::<OPT_LEVEL>(offset));
                            let mut mlen = last_ml;
                            while mlen >= start_ml {
                                // scan downward
                                let pos = cur + mlen;
                                let price = off_price
                                    .wrapping_add(stats.ml_len_price::<OPT_LEVEL>(mlen))
                                    as i32;
                                if pos > last_pos || price < opt[pos as usize].price {
                                    while last_pos < pos {
                                        // fill empty positions, for future
                                        // comparisons
                                        last_pos += 1;
                                        opt[last_pos as usize].price = MAX_PRICE;
                                        // != 0: "not an end of match"
                                        opt[last_pos as usize].litlen = 1;
                                    }
                                    let o = &mut opt[pos as usize];
                                    o.mlen = mlen;
                                    o.off = offset;
                                    o.litlen = 0;
                                    o.price = price;
                                } else if OPT_LEVEL == 0 {
                                    // early update abort; gets ~+10% speed
                                    // for about -0.01 ratio loss
                                    break;
                                }
                                mlen -= 1;
                            }
                        }
                    }
                    opt[last_pos as usize + 1].price = MAX_PRICE;
                    cur += 1;
                }

                last_stretch = opt[last_pos as usize];
                debug_assert!(last_pos >= last_stretch.mlen);
                cur = last_pos - last_stretch.mlen;
            }

            // _shortestPath: cur, last_pos and last_stretch are set
            debug_assert!(opt[0].mlen == 0);
            debug_assert!(last_pos >= last_stretch.mlen);
            debug_assert!(cur == last_pos - last_stretch.mlen);

            if last_stretch.mlen == 0 {
                // no solution: all matches have been converted into
                // literals
                debug_assert!(
                    last_stretch.litlen as usize
                        == (ip as usize - anchor as usize) + last_pos as usize
                );
                ip = ip.add(last_pos as usize);
                continue 'main;
            }
            debug_assert!(last_stretch.off > 0);

            // Update offset history
            if last_stretch.litlen == 0 {
                // finishing on a match: update offset history
                let c = cur as usize;
                *rep = new_rep(opt[c].rep, last_stretch.off, opt[c].litlen == 0);
            } else {
                *rep = last_stretch.rep;
                debug_assert!(cur >= last_stretch.litlen);
                cur -= last_stretch.litlen;
            }

            // Write the shortest path solution. It is stored in `opt` in
            // reverse order, starting from store_end (== cur + 2),
            // partially overwriting `opt`; it changes from stretches (a
            // match followed by literals) to sequences (literals followed
            // by a match).
            {
                let store_end = cur as usize + 2;
                let mut store_start;
                let mut stretch_pos = cur as usize;
                debug_assert!(store_end < OPT_SIZE);
                if last_stretch.litlen > 0 {
                    // last "sequence" is unfinished: just a bunch of literals
                    opt[store_end].litlen = last_stretch.litlen;
                    opt[store_end].mlen = 0;
                    store_start = store_end - 1;
                    opt[store_start] = last_stretch;
                }
                {
                    opt[store_end] = last_stretch; // note: litlen will be fixed
                    store_start = store_end;
                }
                loop {
                    let next_stretch = opt[stretch_pos];
                    opt[store_start].litlen = next_stretch.litlen;
                    if next_stretch.mlen == 0 {
                        // reaching beginning of segment
                        break;
                    }
                    store_start -= 1;
                    opt[store_start] = next_stretch; // note: litlen will be fixed
                    debug_assert!(
                        (next_stretch.litlen + next_stretch.mlen) as usize <= stretch_pos
                    );
                    stretch_pos -= (next_stretch.litlen + next_stretch.mlen) as usize;
                }

                // save sequences
                for (k, o) in opt[store_start..=store_end].iter().enumerate() {
                    let llen = o.litlen as usize;
                    let mlen = o.mlen;
                    let off_base = o.off;
                    let advance = llen + mlen as usize;
                    if mlen == 0 {
                        // only literals => must be the last "sequence",
                        // actually starting a new stream of sequences
                        debug_assert!(store_start + k == store_end);
                        // last "sequence" is a bunch of literals => don't
                        // progress anchor
                        ip = anchor.add(llen);
                        continue; // will finish
                    }
                    let a = anchor as usize - bp as usize;
                    debug_assert!(a + llen <= end);
                    stats.update_stats(&buf[a..a + llen], off_base, mlen);
                    ss.store_seq(buf, a, llen, end, off_base, mlen as usize);
                    anchor = anchor.add(advance);
                    ip = anchor;
                }
            }
            // update all costs
            stats.set_base_prices::<OPT_LEVEL>();
        }
    }

    anchor
}
