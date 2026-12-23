#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Limit {
    Lines(usize),
    Tokens(usize),
}

pub fn estimate_tokens(text: &str) -> usize {
    text.chars().count().div_ceil(4)
}

pub fn fair_shares(sizes: &[usize], total: usize) -> Vec<usize> {
    let mut order: Vec<usize> = (0..sizes.len()).collect();
    order.sort_by_key(|i| (sizes[*i], *i));
    let mut shares = vec![0; sizes.len()];
    let mut remaining = total;
    for (done, index) in order.iter().enumerate() {
        let share = remaining / (sizes.len() - done);
        shares[*index] = sizes[*index].min(share);
        remaining -= shares[*index];
    }
    shares
}

pub fn fit_lines(blocks: &[Vec<&str>], limit: Limit, min_lines: usize) -> Vec<usize> {
    let (per_char, total) = match limit {
        Limit::Lines(n) => (false, n),
        Limit::Tokens(n) => (true, n.saturating_mul(4)),
    };
    let weight = |line: &&str| {
        if per_char {
            line.chars().count() + 1
        } else {
            1
        }
    };
    let mut sizes: Vec<usize> = blocks
        .iter()
        .map(|lines| lines.iter().map(weight).sum())
        .collect();
    loop {
        let kept: Vec<usize> = fair_shares(&sizes, total)
            .into_iter()
            .zip(blocks)
            .map(|(share, lines)| {
                let mut used = 0usize;
                lines
                    .iter()
                    .take_while(|line| {
                        used += weight(line);
                        used <= share
                    })
                    .count()
            })
            .collect();
        let candidates: Vec<usize> = (0..blocks.len()).filter(|i| sizes[*i] > 0).collect();
        let too_short = candidates
            .iter()
            .any(|i| kept[*i] < blocks[*i].len().min(min_lines));
        let largest = candidates.iter().copied().max_by_key(|i| (sizes[*i], *i));
        match largest {
            Some(index) if too_short && candidates.len() > 1 => sizes[index] = 0,
            _ => return kept,
        }
    }
}
