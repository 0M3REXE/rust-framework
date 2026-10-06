<?php

// Run with Herd's PHP. These fixtures exercise Laravel Classic's custom rules
// and wildcard expansion, which Omega expresses through typed lists.
// Audited against ValidationInvokableRuleTest's explicit/implicit cases and
// ValidationValidatorTest's custom object and failed presence check cases.
require __DIR__.'/../../../inspiration/laravel-skeleton/vendor/autoload.php';

$loader = new Illuminate\Translation\ArrayLoader;
$loader->addMessages('en', 'validation', require __DIR__.'/../../../inspiration/laravel-framework/src/Illuminate/Translation/lang/en/validation.php');
$factory = new Illuminate\Validation\Factory(new Illuminate\Translation\Translator($loader, 'en'));

class RejectInput implements Illuminate\Contracts\Validation\ValidationRule
{
    public array $calls = [];

    public function __construct(public bool $implicit = false) {}

    public function validate(string $attribute, mixed $value, Closure $fail): void
    {
        $this->calls[] = $attribute;
        $fail('Rejected.');
    }
}

$cases = [
    ['ordinary missing', (object) [], false, false, false],
    ['ordinary blank', ['value' => ''], false, false, false],
    ['ordinary whitespace', ['value' => " \t"], false, false, false],
    ['ordinary null', ['value' => null], false, false, false],
    ['ordinary nullable null', ['value' => null], false, true, false],
    ['ordinary present', ['value' => 'ok'], false, false, false],
    ['implicit missing', (object) [], true, false, false],
    ['implicit blank', ['value' => ''], true, false, false],
    ['implicit nullable null', ['value' => null], true, true, false],
    ['required stops custom', (object) [], false, false, true],
    ['ordinary empty array', ['value' => []], false, false, false],
    ['ordinary object', ['value' => ['key.with.dot' => '*']], false, false, false],
    ['ordinary false', ['value' => false], false, false, false],
    ['ordinary zero', ['value' => 0], false, false, false],
    ['implicit whitespace', ['value' => " \t"], true, false, false],
    ['required null stops implicit custom', ['value' => null], true, true, true],
];
$fixtures = [];
foreach ($cases as [$name, $input, $implicit, $nullable, $required]) {
    $first = new RejectInput($implicit);
    $second = new RejectInput($implicit);
    $rules = [];
    if ($nullable) $rules[] = 'nullable';
    if ($required) $rules[] = 'required';
    $rules[] = $first;
    $rules[] = $second;
    $validator = $factory->make((array) $input, ['value' => $rules]);
    $errors = $validator->errors()->messages();
    $fixtures[] = compact('name', 'input', 'implicit', 'nullable', 'required') + [
        'kind' => 'custom', 'errors' => (object) $errors,
        'calls' => array_merge($first->calls, $second->calls),
    ];
}
foreach ([
    ['list entries', ['items' => [['name' => 'ok'], ['name' => 'long'], (object) []]]],
    ['sparse list keys', ['items' => [7 => ['name' => 'long'], 2 => (object) []]]],
    ['empty list', ['items' => []]],
] as [$name, $input]) {
    $validator = $factory->make(json_decode(json_encode($input), true), ['items.*.name' => 'required|string|max:2']);
    $fixtures[] = compact('name', 'input') + ['kind' => 'list', 'errors' => (object) $validator->errors()->messages()];
}
file_put_contents(__DIR__.'/validation-rules.json', json_encode($fixtures, JSON_PRETTY_PRINT | JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES)."\n");
