//! Inode and page-mapping operations for the `.rl` bundle.
use super::*;

fn inode_ref<'a>(b: &'a Bundle, path: &str) -> Result<&'a Inode> {
    b.inodes
        .get(path)
        .ok_or_else(|| Error::io(format!("missing {path}")))
}

fn inode_mut<'a>(b: &'a mut Bundle, path: &str) -> Result<&'a mut Inode> {
    b.inodes
        .get_mut(path)
        .ok_or_else(|| Error::io(format!("missing {path}")))
}

pub(super) fn inode_capacity(inode: &Inode) -> Result<u64> {
    inode.extents.iter().try_fold(0u64, |cap, e| {
        cap.checked_add(u64::from(e.count) * PAGE_U64)
            .ok_or_else(|| Error::storage(".rl inode capacity overflow"))
    })
}

pub(super) fn ensure_len(b: &mut Bundle, path: &str, needed: u64) -> Result<()> {
    let cap = inode_capacity(inode_ref(b, path)?)?;
    if needed > cap {
        let extra = pages_for(needed - cap)?;
        let start = alloc_pages(b, extra)?;
        let inode = inode_mut(b, path)?;
        append_extent(&mut inode.extents, start, extra)?;
        inode.len = needed;
        return b.mark_dirty();
    }
    let inode = inode_mut(b, path)?;
    if needed > inode.len {
        inode.len = needed;
        b.mark_dirty()?;
    }
    Ok(())
}

pub(super) fn map_offset(inode: &Inode, off: u64) -> Result<(u32, usize)> {
    let mut remain = off;
    for e in &inode.extents {
        let bytes = e.count as u64 * PAGE_U64;
        if remain < bytes {
            let page = e
                .page
                .checked_add(
                    u32::try_from(remain / PAGE_U64)
                        .map_err(|_| Error::storage(".rl offset page overflow"))?,
                )
                .ok_or_else(|| Error::storage(".rl offset page overflow"))?;
            let within = (remain % PAGE_U64) as usize;
            return Ok((page, within));
        }
        remain -= bytes;
    }
    Err(Error::storage(format!("offset {off} past inode extents")))
}

pub(super) fn append_extent(extents: &mut Vec<Extent>, page: u32, count: u32) -> Result<()> {
    if count == 0 {
        return Ok(());
    }
    if let Some(last) = extents.last_mut() {
        if last.page.checked_add(last.count) == Some(page) {
            last.count = last
                .count
                .checked_add(count)
                .ok_or_else(|| Error::storage(".rl extent overflow"))?;
            return Ok(());
        }
    }
    extents.push(Extent { page, count });
    Ok(())
}

fn remap_page(b: &mut Bundle, path: &str, logical_page: u64, old: u32, new: u32) -> Result<()> {
    let inode = inode_mut(b, path)?;
    let mut next = Vec::with_capacity(inode.extents.len() + 2);
    let mut cursor = 0u64;
    let mut found = false;
    for e in &inode.extents {
        let end = cursor + u64::from(e.count);
        if cursor <= logical_page && logical_page < end {
            let before = (logical_page - cursor) as u32;
            if e.page.checked_add(before) != Some(old) {
                return Err(Error::storage(".rl remap page mismatch"));
            }
            append_extent(&mut next, e.page, before)?;
            append_extent(&mut next, new, 1)?;
            append_extent(&mut next, old + 1, e.count - before - 1)?;
            found = true;
        } else {
            append_extent(&mut next, e.page, e.count)?;
        }
        cursor = end;
    }
    if !found {
        return Err(Error::storage(".rl remap outside inode"));
    }
    inode.extents = next;
    free_pages(b, old, 1)?;
    b.mark_dirty()
}

pub(super) fn write_bytes(b: &mut Bundle, path: &str, pos: u64, buf: &[u8]) -> Result<u64> {
    if buf.is_empty() {
        return Ok(pos);
    }
    b.writable()?;
    let inode = inode_ref(b, path)?;
    let old_len = inode.len;
    let end = pos
        .checked_add(buf.len() as u64)
        .ok_or_else(|| Error::storage(".rl write offset overflow"))?;
    let start = pos.min(old_len);
    let mut first_page = if end > inode_capacity(inode)? && start % PAGE_U64 != 0 {
        let page = map_offset(inode, start)?.0;
        Some((page, b.access.read_page(page)?))
    } else {
        None
    };
    let old_next_page = b.next_page;
    ensure_len(b, path, end)?;
    let wal = is_wal_path(path);
    let mut cursor = start;
    while cursor < end {
        let (page, within) = map_offset(inode_ref(b, path)?, cursor)?;
        let n = (PAGE_U64 - within as u64).min(end - cursor) as usize;
        let gap = pos.saturating_sub(cursor).min(n as u64) as usize;
        if gap == PAGE && page >= old_next_page {
            cursor += PAGE_U64;
            continue;
        }
        let mut pg = if (within == 0 && n == PAGE) || cursor - within as u64 >= old_len {
            [0u8; PAGE]
        } else {
            match first_page.take_if(|(cached, _)| *cached == page) {
                Some((_, cached)) => cached,
                None => b.access.read_page(page)?,
            }
        };
        pg[within..within + gap].fill(0);
        if gap < n {
            let source = (cursor + gap as u64 - pos) as usize;
            pg[within + gap..within + n].copy_from_slice(&buf[source..source + n - gap]);
        }
        if wal && b.access.is_selected(page, 1) {
            if within == 0 && n == PAGE {
                b.access.read_page(page)?;
            }
            let new = alloc_pages(b, 1)?;
            #[cfg(test)]
            {
                b.io_counts.copies += 1;
                b.fail("copy_read")?;
            }
            b.data_page(new, &pg, true)?;
            remap_page(b, path, cursor / PAGE_U64, page, new)?;
        } else {
            b.data_page(page, &pg, wal)?;
        }
        cursor += n as u64;
    }
    if end > old_len {
        inode_mut(b, path)?.len = end;
        if !wal || inode_ref(b, path)?.id != wal_tail_hint(b).0 {
            b.mark_dirty()?;
        }
    }
    Ok(end)
}

pub(super) fn read_bytes(b: &mut Bundle, path: &str, mut pos: u64, buf: &mut [u8]) -> Result<u64> {
    let inode = inode_ref(b, path)?;
    if pos
        .checked_add(buf.len() as u64)
        .is_none_or(|end| end > inode.len)
    {
        return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "eof").into());
    }
    let mut done = 0usize;
    while done < buf.len() {
        let (page, within) = map_offset(inode_ref(b, path)?, pos)?;
        let pg = b.access.read_page(page)?;
        let n = (PAGE - within).min(buf.len() - done);
        buf[done..done + n].copy_from_slice(&pg[within..within + n]);
        done += n;
        pos += n as u64;
    }
    Ok(pos)
}

pub(super) fn ensure_inode(b: &mut Bundle, path: &str, create: bool, truncate: bool) -> Result<()> {
    if !create && !truncate {
        inode_ref(b, path)?;
        return Ok(());
    }
    {
        b.writable()?;
        if create {
            if !b.inodes.contains_key(path) {
                let id = b.next_inode;
                b.next_inode = b
                    .next_inode
                    .checked_add(1)
                    .ok_or_else(|| Error::storage(".rl inode id overflow"))?;
                b.inodes.insert(
                    path.to_string(),
                    Inode {
                        id,
                        len: 0,
                        extents: Vec::new(),
                    },
                );
                b.mark_dirty()?;
            }
        } else {
            inode_ref(b, path)?;
        }
        if truncate {
            let inode = inode_mut(b, path)?;
            inode.len = 0;
            let extents = std::mem::take(&mut inode.extents);
            for e in extents {
                free_pages(b, e.page, e.count)?;
            }
            b.mark_dirty()?;
        }
        Ok(())
    }
}

pub(super) fn truncate_inode(b: &mut Bundle, path: &str, len: u64) -> Result<()> {
    let current = inode_ref(b, path)?.len;
    if len >= current {
        return ensure_len(b, path, len);
    }
    let keep_pages = len.div_ceil(PAGE_U64) as u32;
    let extents = std::mem::take(&mut inode_mut(b, path)?.extents);
    let mut kept = Vec::new();
    let mut remaining = keep_pages;
    for extent in extents {
        let keep = remaining.min(extent.count);
        append_extent(&mut kept, extent.page, keep)?;
        remaining -= keep;
        if keep < extent.count {
            free_pages(b, extent.page + keep, extent.count - keep)?;
        }
    }
    let inode = inode_mut(b, path)?;
    inode.extents = kept;
    inode.len = len;
    b.mark_dirty()
}

pub(super) fn drop_inode(b: &mut Bundle, path: &str) -> Result<()> {
    if let Some(inode) = b.inodes.remove(path) {
        for e in inode.extents {
            free_pages(b, e.page, e.count)?;
        }
        b.mark_dirty()?;
    }
    Ok(())
}
