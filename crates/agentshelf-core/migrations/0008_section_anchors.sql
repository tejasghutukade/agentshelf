-- HTML headings keep their id (`#install`), so a reference can come with a
-- link that opens the exact spot in the page. NULL for other formats.
ALTER TABLE sections ADD COLUMN anchor TEXT;
