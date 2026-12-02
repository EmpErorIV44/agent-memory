# Invoice total rounding

Line extensions retain original precision. Only the invoice total is rounded to cents using midpoint-to-even.

Implementation record: `RoundInvoiceTotal` in `src/billing/round_invoice.rs`.
