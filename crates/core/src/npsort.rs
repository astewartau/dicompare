//! numpy's generic argsort quicksort (`npysort/quicksort.cpp`, `aquicksort_`
//! with its heapsort fallback), which is what `np.argsort(kind="quicksort")`
//! runs where numpy has no SIMD sort (Pyodide, so dicompare-web). pandas sorts
//! the session by InstanceNumber with it, and the order of equal numbers is
//! this algorithm's, so it is ported step by step.

const SMALL_QUICKSORT: usize = 15;

fn msb(mut n: usize) -> i32 {
    let mut depth = 0;
    n >>= 1;
    while n > 0 {
        depth += 1;
        n >>= 1;
    }
    depth
}

fn aheapsort<T, F: Fn(&T, &T) -> bool>(v: &[T], t: &mut [usize], less: &F) {
    let n0 = t.len();
    // 1-based indexing as in numpy (a = tosort - 1)
    let get = |t: &[usize], i: usize| t[i - 1];
    let mut n = n0;
    let mut l = n >> 1;
    while l > 0 {
        let tmp = get(t, l);
        let mut i = l;
        let mut j = l << 1;
        while j <= n {
            if j < n && less(&v[get(t, j)], &v[get(t, j + 1)]) {
                j += 1;
            }
            if less(&v[tmp], &v[get(t, j)]) {
                t[i - 1] = get(t, j);
                i = j;
                j += j;
            } else {
                break;
            }
        }
        t[i - 1] = tmp;
        l -= 1;
    }
    while n > 1 {
        let tmp = get(t, n);
        t[n - 1] = get(t, 1);
        n -= 1;
        let mut i = 1;
        let mut j = 2;
        while j <= n {
            if j < n && less(&v[get(t, j)], &v[get(t, j + 1)]) {
                j += 1;
            }
            if less(&v[tmp], &v[get(t, j)]) {
                t[i - 1] = get(t, j);
                i = j;
                j += j;
            } else {
                break;
            }
        }
        t[i - 1] = tmp;
    }
}

/// `np.argsort(v, kind="quicksort")` without SIMD dispatch.
pub fn argsort<T, F: Fn(&T, &T) -> bool>(v: &[T], less: F) -> Vec<usize> {
    let num = v.len();
    let mut t: Vec<usize> = (0..num).collect();
    if num < 2 {
        return t;
    }
    let mut pl: usize = 0;
    let mut pr: usize = num - 1;
    let mut stack: Vec<(usize, usize, i32)> = Vec::new();
    let mut cdepth: i32 = msb(num) * 2;
    loop {
        if cdepth < 0 {
            aheapsort(v, &mut t[pl..=pr], &less);
        } else {
            while pr - pl > SMALL_QUICKSORT {
                let pm = pl + ((pr - pl) >> 1);
                if less(&v[t[pm]], &v[t[pl]]) {
                    t.swap(pm, pl);
                }
                if less(&v[t[pr]], &v[t[pm]]) {
                    t.swap(pr, pm);
                }
                if less(&v[t[pm]], &v[t[pl]]) {
                    t.swap(pm, pl);
                }
                let vp = t[pm];
                let mut pi = pl;
                let mut pj = pr - 1;
                t.swap(pm, pj);
                loop {
                    loop {
                        pi += 1;
                        if !less(&v[t[pi]], &v[vp]) {
                            break;
                        }
                    }
                    loop {
                        pj -= 1;
                        if !less(&v[vp], &v[t[pj]]) {
                            break;
                        }
                    }
                    if pi >= pj {
                        break;
                    }
                    t.swap(pi, pj);
                }
                let pk = pr - 1;
                t.swap(pi, pk);
                cdepth -= 1;
                if pi - pl < pr - pi {
                    stack.push((pi + 1, pr, cdepth));
                    pr = pi - 1;
                } else {
                    stack.push((pl, pi - 1, cdepth));
                    pl = pi + 1;
                }
            }
            for pi in pl + 1..=pr {
                let vi = t[pi];
                let mut pj = pi;
                while pj > pl && less(&v[vi], &v[t[pj - 1]]) {
                    t[pj] = t[pj - 1];
                    pj -= 1;
                }
                t[pj] = vi;
            }
        }
        match stack.pop() {
            Some((l, r, d)) => {
                pl = l;
                pr = r;
                cdepth = d;
            }
            None => break,
        }
    }
    t
}
