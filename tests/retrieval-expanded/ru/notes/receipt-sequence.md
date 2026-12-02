# Нумерация кассовых чеков

Номер кассового чека резервируется после подтверждения оплаты. Повтор с тем же ключом операции возвращает ранее выделенный номер.

Implementation record: `ReserveReceiptNumber` in `src/checkout/reserve_receipt.rs`.
