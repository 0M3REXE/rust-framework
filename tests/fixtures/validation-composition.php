<?php

// Run with Herd's PHP. Collection counts and conditional messages are supplied
// by Laravel Classic. Omega's distinct rule reports on the whole collection.
// Audited against ValidationValidatorTest's min/max, required_if,
// required_with, prohibited_if (including prohibitedRulesData), and confirmed.
require __DIR__.'/../../../inspiration/laravel-skeleton/vendor/autoload.php';
$loader = new Illuminate\Translation\ArrayLoader;
$loader->addMessages('en', 'validation', require __DIR__.'/../../../inspiration/laravel-framework/src/Illuminate/Translation/lang/en/validation.php');
$factory = new Illuminate\Validation\Factory(new Illuminate\Translation\Translator($loader, 'en'));

$cases = [
    ['minimum empty', ['value' => []], 'min_items', ['value' => 'array|min:1']],
    ['minimum boundary', ['value' => ['a']], 'min_items', ['value' => 'array|min:1']],
    ['maximum boundary', ['value' => ['a', 'b']], 'max_items', ['value' => 'array|max:2']],
    ['maximum too many', ['value' => ['a', 'b', 'c']], 'max_items', ['value' => 'array|max:2']],
    ['count sparse entries', ['value' => [7 => 'a', 42 => 'b']], 'max_items', ['value' => 'array|max:2']],
    ['required if active missing', ['delivery' => 'ship'], 'required_if', ['value' => 'nullable|required_if:delivery,ship|string']],
    ['required if inactive', ['delivery' => 'pickup'], 'required_if', ['value' => 'nullable|required_if:delivery,ship|string']],
    ['required if missing target', (object) [], 'required_if', ['value' => 'nullable|required_if:delivery,ship|string']],
    ['required if active null', ['delivery' => 'ship', 'value' => null], 'required_if', ['value' => 'nullable|required_if:delivery,ship|string']],
    ['required if active array', ['delivery' => 'ship', 'value' => []], 'required_if', ['value' => 'nullable|required_if:delivery,ship|string']],
    ['required if filled', ['delivery' => 'ship', 'value' => 'ok'], 'required_if', ['value' => 'nullable|required_if:delivery,ship|string']],
    ['required numeric form', ['count' => '02'], 'required_if_number', ['value' => 'nullable|required_if:count,2|string']],
    ['required boolean', ['enabled' => true], 'required_if_bool', ['value' => 'nullable|required_if:enabled,true|string']],
    ['required null reference', ['delivery' => null], 'required_if_null', ['value' => 'nullable|required_if:delivery,null|string']],
    ['required missing null reference', (object) [], 'required_if_null', ['value' => 'nullable|required_if:delivery,null|string']],
    ['prohibited missing null reference', ['value' => 'bad'], 'prohibited_if_null', ['value' => 'nullable|prohibited_if:delivery,null|string']],
    ['prohibited null reference', ['delivery' => null, 'value' => 'bad'], 'prohibited_if_null', ['value' => 'nullable|prohibited_if:delivery,null|string']],
    ['required with false', ['phone' => false], 'required_with', ['value' => 'nullable|required_with:phone,contact_name|string']],
    ['required with zero', ['phone' => 0], 'required_with', ['value' => 'nullable|required_with:phone,contact_name|string']],
    ['required with blank', ['phone' => '  '], 'required_with', ['value' => 'nullable|required_with:phone,contact_name|string']],
    ['required with empty array', ['phone' => []], 'required_with', ['value' => 'nullable|required_with:phone,contact_name|string']],
    ['required with absent', (object) [], 'required_with', ['value' => 'nullable|required_with:phone,contact_name|string']],
    ['prohibited active', ['delivery' => 'pickup', 'value' => 'bad'], 'prohibited_if', ['value' => 'nullable|prohibited_if:delivery,pickup|string']],
    ['prohibited null', ['delivery' => 'pickup', 'value' => null], 'prohibited_if', ['value' => 'nullable|prohibited_if:delivery,pickup|string']],
    ['prohibited inactive', ['delivery' => 'ship', 'value' => 'ok'], 'prohibited_if', ['value' => 'nullable|prohibited_if:delivery,pickup|string']],
    ['prohibited missing target', ['value' => 'ok'], 'prohibited_if', ['value' => 'nullable|prohibited_if:delivery,pickup|string']],
    ['confirmation missing', ['value' => 'secret'], 'confirmed', ['value' => 'confirmed']],
    ['confirmation matches', ['value' => 'secret', 'value_confirmation' => 'secret'], 'confirmed', ['value' => 'confirmed']],
    ['confirmation mismatch', ['value' => 'secret', 'value_confirmation' => 'different'], 'confirmed', ['value' => 'confirmed']],
    ['confirmation strict', ['value' => 1, 'value_confirmation' => '1'], 'confirmed', ['value' => 'confirmed']],
    ['confirmation null and missing', ['value' => null], 'confirmed', ['value' => 'confirmed']],
    ['minimum above boundary', ['value' => ['a', 'b']], 'min_items', ['value' => 'array|min:1']],
    ['maximum empty', ['value' => []], 'max_items', ['value' => 'array|max:2']],
    ['count associative keys', ['value' => ['one' => 'a', 'two' => 'b', 'three' => 'c']], 'max_items', ['value' => 'array|max:2']],
    ['required if zero number', ['count' => 0], 'required_if_zero', ['value' => 'nullable|required_if:count,0|string']],
    ['required if zero form', ['count' => '0'], 'required_if_zero', ['value' => 'nullable|required_if:count,0|string']],
    ['required if numeric inactive', ['count' => 3], 'required_if_number', ['value' => 'nullable|required_if:count,2|string']],
    ['required if boolean inactive', ['enabled' => false], 'required_if_bool', ['value' => 'nullable|required_if:enabled,true|string']],
    ['required if false', ['enabled' => false], 'required_if_false', ['value' => 'nullable|required_if:enabled,false|string']],
    ['required if null is not false', ['enabled' => null], 'required_if_false', ['value' => 'nullable|required_if:enabled,false|string']],
    ['required with second reference', ['contact_name' => 'Taylor'], 'required_with', ['value' => 'nullable|required_with:phone,contact_name|string']],
    ['required with null references', ['phone' => null, 'contact_name' => null], 'required_with', ['value' => 'nullable|required_with:phone,contact_name|string']],
    ['required with blank value', ['phone' => '123', 'value' => ''], 'required_with', ['value' => 'nullable|required_with:phone,contact_name|string']],
    ['required with filled value', ['phone' => '123', 'value' => 'ok'], 'required_with', ['value' => 'nullable|required_with:phone,contact_name|string']],
    ['inactive requirement still validates null', ['phone' => ''], 'required_with_not_nullable', ['value' => 'required_with:phone|string']],
    ['inactive requirement rejects present null', ['phone' => '', 'value' => null], 'required_with_not_nullable', ['value' => 'required_with:phone|string']],
    ['active requirement stops string on null', ['phone' => '123', 'value' => null], 'required_with_not_nullable', ['value' => 'required_with:phone|string']],
    ['prohibited missing value', ['delivery' => 'pickup'], 'prohibited_if_only', ['value' => 'prohibited_if:delivery,pickup']],
    ['prohibited empty string', ['delivery' => 'pickup', 'value' => ''], 'prohibited_if_only', ['value' => 'prohibited_if:delivery,pickup']],
    ['prohibited whitespace', ['delivery' => 'pickup', 'value' => ' '], 'prohibited_if_only', ['value' => 'prohibited_if:delivery,pickup']],
    ['prohibited empty array', ['delivery' => 'pickup', 'value' => []], 'prohibited_if_only', ['value' => 'prohibited_if:delivery,pickup']],
    ['prohibited false is filled', ['delivery' => 'pickup', 'value' => false], 'prohibited_if_only', ['value' => 'prohibited_if:delivery,pickup']],
    ['prohibited zero is filled', ['delivery' => 'pickup', 'value' => 0], 'prohibited_if_only', ['value' => 'prohibited_if:delivery,pickup']],
    ['prohibited nonempty array', ['delivery' => 'pickup', 'value' => ['a']], 'prohibited_if_only', ['value' => 'prohibited_if:delivery,pickup']],
    ['confirmation absent value', (object) [], 'confirmed', ['value' => 'confirmed']],
    ['confirmation blank value', ['value' => '', 'value_confirmation' => 'different'], 'confirmed', ['value' => 'confirmed']],
    ['confirmation numeric strings strict', ['value' => '1e2', 'value_confirmation' => '100'], 'confirmed', ['value' => 'confirmed']],
    ['confirmation null mismatch', ['value' => null, 'value_confirmation' => 'text'], 'confirmed', ['value' => 'confirmed']],
    ['confirmation arrays match', ['value' => ['a'], 'value_confirmation' => ['a']], 'confirmed', ['value' => 'confirmed']],
];
$fixtures = [];
foreach ($cases as [$name, $input, $kind, $rules]) {
    $validator = $factory->make((array) $input, $rules);
    $fixtures[] = compact('name', 'input', 'kind') + ['errors' => (object) $validator->errors()->messages()];
}
foreach ([['unique', ['a', 'b']], ['duplicate', ['a', 'a']], ['strict types', [1, '1']], ['case-sensitive', ['a', 'A']], ['strict numeric strings', ['0100', '100']], ['distinct empty', []]] as [$name, $values]) {
    $input = ['value' => $values];
    $validator = $factory->make($input, ['value.*' => 'distinct:strict']);
    $fixtures[] = compact('name', 'input') + ['kind' => 'distinct', 'passes' => $validator->passes()];
}
file_put_contents(__DIR__.'/validation-composition.json', json_encode($fixtures, JSON_PRETTY_PRINT | JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES)."\n");
