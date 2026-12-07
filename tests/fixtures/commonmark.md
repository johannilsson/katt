# CommonMark

Core CommonMark syntax, without GitHub extensions.

## Headings

### Level three

#### Level four

##### Level five

###### Level six

Setext heading one
==================

Setext heading two
------------------

## Paragraphs and line breaks

A paragraph that spans
two source lines is joined into one.

A hard break with a backslash\
and one with two trailing spaces  
end here.

## Emphasis

*Emphasis*, _also emphasis_, **strong**, __also strong__, and ***both at once***.
Nested: **strong with *emphasis* inside**.

## Code

Inline `code`, and ``code with a ` backtick``.

    indented code block
    second line

```rust
fn main() {
    println!("fenced with a language");
}
```

~~~
tilde fence, no language
~~~

## Block quotes

> A quote.
>
> > A nested quote.
>
> Back to the outer quote, with a list:
>
> - one
> - two

## Lists

- Bullet with dash
- Second bullet
  - Nested bullet
    - Deeper bullet

* Bullet with star

1. First
2. Second
   1. Nested ordered
3. Third

7) Starts at seven
8) Eight

- Loose list item

  with a second paragraph.

- Another loose item

## Thematic breaks

***

---

___

## Links

An [inline link](https://commonmark.org), one [with a title](https://spec.commonmark.org "Spec"),
a [reference link][ref], a [collapsed reference][], and an autolink <https://example.com>.
An email autolink: <katt@example.com>.

[ref]: https://commonmark.org/help/
[collapsed reference]: https://spec.commonmark.org/0.31.2/

## Images

![Alt text for a missing image](missing.png)

## Escapes and entities

\*not emphasis\*, \# not a heading, \[not a link\]

Entities: &amp; &copy; &lt;tag&gt; &#35; &#x263A;

## HTML

<div>
Block-level HTML.
</div>

Inline <em>HTML</em> inside a paragraph.
